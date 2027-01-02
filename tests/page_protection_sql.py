"""Actual protection migration and SQL, using disposable SQLite databases."""
import sqlite3
import tempfile
from contextlib import closing
from pathlib import Path

from admin_activity_sql import constant, MIGRATIONS
from metadata_migrations import apply, assert_integrity, database, must_reject
from maintenance_policy_sql import seed, query, SESSION

NAME = "20270101235900_add_page_protection_controls.sql"
LOOKUP = query("src/routes/page_protection.rs","LOOKUP_SQL")
UPDATE = query("src/routes/page_protection.rs","UPDATE_PROTECTION_SQL")
RELEASE = query("src/routes/page_protection.rs","RELEASE_EXCLUDED_LOCK_SQL")
INSERT = query("src/routes/page_protection.rs","INSERT_PROTECTION_LOG_SQL")
LOG = constant("LOG_SQL")
COUNT = constant("LOG_COUNT_SQL")


def main():
    with database() as db, database() as fresh:
        apply(db, [p for p in MIGRATIONS if p.name < NAME])
        seed(db)
        db.execute("""INSERT INTO pages(id,path,title,markdown,html,toc_html,render_version)
                      VALUES(6,'Page2/Child','Child','child','<p>child</p>','',3)""")
        db.execute("INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id) VALUES(2,1,'Page2','test',2)")
        db.execute("UPDATE pages SET html='<p>test</p>',toc_html='',render_version=3 WHERE id=2")
        db.execute("INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role) VALUES(4,3,'user','staff')")
        db.commit()
        tables = ("users","user_sessions","pages","page_revisions","page_edit_locks",
                  "wiki_moderation_settings","admin_role_changes")
        columns = {t: ",".join(r[1] for r in db.execute(f"PRAGMA table_info({t})")) for t in tables}
        def snapshot():
            return {t: db.execute(f"SELECT {cols} FROM {t} ORDER BY 1").fetchall()
                    for t, cols in columns.items()}
        before = snapshot()
        apply(db, [p for p in MIGRATIONS if p.name == NAME])
        apply(fresh, [p for p in MIGRATIONS if p.name <= NAME])
        assert before == snapshot()
        assert db.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall() == (
            fresh.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall())
        assert db.execute("SELECT id,is_protected,protection_version FROM pages ORDER BY id").fetchall() == [
            (1,1,0),(2,0,0),(3,0,0),(4,0,0),(5,0,0),(6,0,0)]
        apply(db, [p for p in MIGRATIONS if p.name > NAME])
        assert db.execute(COUNT).fetchone() == (1,)
        for payload in [(4,2,"Page2",0,0,None),(999,2,"Page2",0,1,None),(4,999,"Page2",0,1,None),
                        (4,2,"",0,1,None),(4,2,"Page2",0,2,None),(4,2,"Page2",0,1,"x"*251)]:
            must_reject(db, INSERT, payload)
        must_reject(db, "UPDATE pages SET protection_version=-1 WHERE id=2")
        assert db.execute(UPDATE,(0,2,"Page2",0)).rowcount == 0
        assert db.execute(UPDATE,(1,2,"Page2",3)).rowcount == 0
        assert db.execute(UPDATE,(1,2,"Wrong",0)).rowcount == 0
        db.commit()
        print("PASS: additive migration, original page flags/leases/revisions intact, constraints and guarded update")

        def state(id):
            return db.execute("SELECT is_protected,write_restricted,protection_version FROM pages WHERE id=?",(id,)).fetchone()

        def locks():
            return db.execute("SELECT page_id,user_id FROM page_edit_locks ORDER BY page_id").fetchall()

        def mutate(id, path, desired, actor, reason=None):
            old = db.execute(LOOKUP,(path,)).fetchone()
            version = old[-1]
            assert db.execute(UPDATE,(desired,id,path,version)).rowcount == 1
            if desired:
                db.execute(RELEASE,(id,))
            db.execute(INSERT,(actor,id,path,old[2],desired,reason))

        db.execute("""CREATE TRIGGER fail_protection BEFORE INSERT ON page_protection_changes
            BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
        db.commit()
        db.execute("BEGIN IMMEDIATE")
        try:
            mutate(2,"Page2",1,3)
        except sqlite3.IntegrityError as e:
            assert "test rollback" in str(e)
        else:
            raise AssertionError("Audit failure was not simulated")
        assert state(2) == (1,1,1)
        assert (2,2) not in locks()
        db.rollback()
        assert before == snapshot() and state(2) == (0,0,0)
        db.execute("DROP TRIGGER fail_protection")
        db.commit()

        db.execute("BEGIN IMMEDIATE")
        # Trusted users are still ordinary; staff session is valid.
        assert db.execute(SESSION,(3,"session-3")).fetchone()[-1] == 1
        assert db.execute(SESSION,(2,"session-2")).fetchone()[1] == "user"
        mutate(2,"Page2",1,3,"protect")
        db.commit()
        assert state(2) == (1,1,1) and state(6) == (0,0,0)
        assert locks() == [(1,1),(3,3),(4,4),(5,5)]
        assert db.execute(UPDATE,(0,2,"Page2",0)).rowcount == 0
        db.commit()
        db.execute("BEGIN IMMEDIATE")
        mutate(3,"Page3",1,4)
        assert (3,3) in locks()  # still authorized
        mutate(2,"Page2",0,4)
        db.commit()
        assert state(2) == (0,0,2)
        assert db.execute(UPDATE,(1,2,"Page2",0)).rowcount == 0
        assert (2,2) not in locks()
        assert db.execute("SELECT * FROM page_revisions ORDER BY id").fetchall() == before["page_revisions"]
        assert db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall() == before["user_sessions"]
        page_compare = columns["pages"].split(",")
        page_compare.remove("is_protected")
        assert db.execute("SELECT "+",".join(page_compare)+" FROM pages WHERE id=2").fetchone() == tuple(
            value for col,value in zip(columns["pages"].split(","),before["pages"][1]) if col != "is_protected")
        print("PASS: audit/lock rollback, selective release, ABA, no revision or content changes, no recursive protection")

        # Protection and trash are independent.
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=4 WHERE id=2")
        assert state(2) == (0,1,2)
        mutate(2,"Page2",1,3)
        assert state(2) == (1,1,3)
        db.execute("UPDATE pages SET trashed_at=NULL,trashed_by=NULL WHERE id=2")
        assert state(2) == (1,1,3)
        # Direct flag update still advances the version, even without the web
        # operation's audit or lock-release step.
        db.execute("UPDATE pages SET is_protected=0 WHERE id=2")
        assert state(2) == (0,0,4)
        db.execute("UPDATE pages SET is_protected=0 WHERE id=2")
        assert state(2) == (0,0,4)
        db.commit()

        # Historical audit rows remain after rename and deletion.
        db.execute("UPDATE pages SET path='Renamed' WHERE id=2")
        assert db.execute("SELECT DISTINCT page_path FROM page_protection_changes WHERE page_id=2").fetchall() == [("Page2",)]
        db.execute("DELETE FROM pages WHERE id=2")
        assert db.execute("SELECT COUNT(*) FROM page_protection_changes WHERE page_id IS NULL AND page_path='Page2'").fetchone() == (3,)
        db.commit()
        entries = db.execute(LOG,(50,0)).fetchall()
        assert db.execute(COUNT).fetchone() == (5,)
        events = [e for e in entries if e[8] == "protection"]
        assert len(events) == 4
        assert events[0][25:] == (None,"Page2",0,1)
        assert events[1][25:] == (None,"Page2",1,0)
        assert events[2][25:] == (3,"Page3",0,1)
        assert events[3][25:] == (None,"Page2",0,1)
        assert events[3][6] == "protect" and events[3][1] == "user3"
        assert_integrity(db)
        assert_integrity(fresh)
        print("PASS: independent trash state, version trigger, combined log survives rename/deletion and integrity")


def concurrent_forms():
    # Two connections read the same form version. The first writer wins; the
    # second cannot replay the stale confirmation even if the state later
    # returns to its original value.
    with tempfile.TemporaryDirectory() as directory:
        path = str(Path(directory) / "protection.db")
        with closing(sqlite3.connect(path,timeout=0)) as staff, closing(sqlite3.connect(path,timeout=0)) as admin:
            for connection in (staff,admin):
                connection.execute("PRAGMA foreign_keys=ON")
            apply(staff,MIGRATIONS)
            seed(staff)
            assert admin.execute(LOOKUP,("Page2",)).fetchone()[-1] == 0
            staff.execute("BEGIN IMMEDIATE")
            assert staff.execute(UPDATE,(1,2,"Page2",0)).rowcount == 1
            staff.execute(RELEASE,(2,))
            staff.execute(INSERT,(3,2,"Page2",0,1,None))
            try:
                admin.execute("BEGIN IMMEDIATE")
            except sqlite3.OperationalError as error:
                assert "locked" in str(error)
            else:
                raise AssertionError("Concurrent writer bypassed guard")
            staff.commit()
            admin.execute("BEGIN IMMEDIATE")
            assert admin.execute(UPDATE,(0,2,"Page2",1)).rowcount == 1
            admin.execute(INSERT,(4,2,"Page2",1,0,None))
            admin.commit()
            staff.execute("BEGIN IMMEDIATE")
            assert staff.execute(UPDATE,(1,2,"Page2",0)).rowcount == 0
            staff.rollback()
            assert admin.execute(LOOKUP,("Page2",)).fetchone()[-1] == 2
            assert_integrity(admin)
    print("PASS: real competing SQLite connections and stale confirmation after ABA")


if __name__ == "__main__":
    main()
    concurrent_forms()
