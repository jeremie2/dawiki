"""Actual visibility migration and SQL, using disposable SQLite databases."""
import sqlite3
import tempfile
from contextlib import closing
from itertools import product
from pathlib import Path

from admin_activity_sql import constant, MIGRATIONS
from metadata_migrations import apply, assert_integrity, database, must_reject
from maintenance_policy_sql import seed, query, SESSION
from attachment_archive_migrations import query as inline_query

NAME = "20270102010000_add_page_content_visibility.sql"
LOOKUP = query("src/routes/page_visibility.rs","LOOKUP_SQL")
UPDATE = query("src/routes/page_visibility.rs","UPDATE_VISIBILITY_SQL")
RELEASE = query("src/routes/page_visibility.rs","RELEASE_EXCLUDED_LOCK_SQL")
INSERT = query("src/routes/page_visibility.rs","INSERT_VISIBILITY_LOG_SQL")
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
        apply(fresh, MIGRATIONS)
        assert before == snapshot()
        assert db.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall() == (
            fresh.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall())
        assert db.execute("SELECT id,is_hidden,visibility_version FROM pages ORDER BY id").fetchall() == [
            (1,0,0),(2,0,0),(3,0,0),(4,0,0),(5,0,0),(6,0,0)]
        assert db.execute(COUNT).fetchone() == (1,)
        for payload in [(4,2,"Page2",0,0,None),(999,2,"Page2",0,1,None),(4,999,"Page2",0,1,None),
                        (4,2,"",0,1,None),(4,2,"Page2",0,2,None),(4,2,"Page2",0,1,"x"*251)]:
            must_reject(db, INSERT, payload)
        must_reject(db, "UPDATE pages SET visibility_version=-1 WHERE id=2")
        assert db.execute(UPDATE,(0,2,"Page2",0)).rowcount == 0
        assert db.execute(UPDATE,(1,2,"Page2",3)).rowcount == 0
        assert db.execute(UPDATE,(1,2,"Wrong",0)).rowcount == 0
        db.commit()
        print("PASS: additive migration, original page flags/leases/revisions intact, constraints and guarded update")

        def state(id):
            return db.execute("SELECT is_hidden,effective_write_restricted,visibility_version FROM pages WHERE id=?",(id,)).fetchone()

        def locks():
            return db.execute("SELECT page_id,user_id FROM page_edit_locks ORDER BY page_id").fetchall()

        def mutate(id, path, desired, actor, reason=None):
            old = db.execute(LOOKUP,(path,)).fetchone()
            version = old[-1]
            assert db.execute(UPDATE,(desired,id,path,version)).rowcount == 1
            if desired:
                db.execute(RELEASE,(id,))
            db.execute(INSERT,(actor,id,path,old[2],desired,reason))

        db.execute("""CREATE TRIGGER fail_visibility BEFORE INSERT ON page_visibility_changes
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
        db.execute("DROP TRIGGER fail_visibility")
        db.commit()

        db.execute("BEGIN IMMEDIATE")
        # Trusted users are still ordinary; staff session is valid.
        assert db.execute(SESSION,(3,"session-3")).fetchone()[-1] == 1
        assert db.execute(SESSION,(2,"session-2")).fetchone()[1] == "user"
        mutate(2,"Page2",1,3,"hide")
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
        assert db.execute("SELECT "+",".join(page_compare)+" FROM pages WHERE id=2").fetchone() == before["pages"][1]
        print("PASS: audit/lock rollback, selective release, ABA, no revision or content changes, no recursive hiding")

        # Visibility, protection and trash are independent. Check the entire
        # boolean matrix, including preservation of the old generated column.
        for protected, hidden, trashed in product((0,1), repeat=3):
            db.execute("SAVEPOINT flags")
            db.execute("""UPDATE pages SET is_protected=?,is_hidden=?,
                trashed_at=CASE WHEN ? THEN CURRENT_TIMESTAMP END,
                trashed_by=CASE WHEN ? THEN 4 END WHERE id=2""",
                (protected,hidden,trashed,trashed))
            assert db.execute("""SELECT is_protected,is_hidden,write_restricted,
                effective_write_restricted FROM pages WHERE id=2""").fetchone() == (
                protected,hidden,int(bool(protected or trashed)),int(bool(protected or hidden or trashed)))
            db.execute("ROLLBACK TO flags")
            db.execute("RELEASE flags")
        assert db.execute("SELECT is_protected,protection_version FROM pages WHERE id=1").fetchone() == (1,0)
        must_reject(db, "UPDATE pages SET is_hidden=2 WHERE id=2")

        # Visibility and trash are independent.
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=4 WHERE id=2")
        assert state(2) == (0,1,2)
        mutate(2,"Page2",1,3)
        assert state(2) == (1,1,3)
        db.execute("UPDATE pages SET trashed_at=NULL,trashed_by=NULL WHERE id=2")
        assert state(2) == (1,1,3)
        # Direct flag update still advances the version, even without the web
        # operation's audit or lock-release step.
        db.execute("UPDATE pages SET is_hidden=0 WHERE id=2")
        assert state(2) == (0,0,4)
        db.execute("UPDATE pages SET is_hidden=0 WHERE id=2")
        assert state(2) == (0,0,4)
        db.commit()

        # Historical audit rows remain after rename and deletion.
        db.execute("UPDATE pages SET path='Renamed' WHERE id=2")
        assert db.execute("SELECT DISTINCT page_path FROM page_visibility_changes WHERE page_id=2").fetchall() == [("Page2",)]
        db.execute("DELETE FROM pages WHERE id=2")
        assert db.execute("SELECT COUNT(*) FROM page_visibility_changes WHERE page_id IS NULL AND page_path='Page2'").fetchone() == (3,)
        db.commit()
        entries = db.execute(LOG,(50,0)).fetchall()
        assert db.execute(COUNT).fetchone() == (5,)
        events = [e for e in entries if e[8] == "visibility"]
        assert len(events) == 4
        assert events[0][25:] == (None,"Page2",0,1)
        assert events[1][25:] == (None,"Page2",1,0)
        assert events[2][25:] == (3,"Page3",0,1)
        assert events[3][25:] == (None,"Page2",0,1)
        assert events[3][6] == "hide" and events[3][1] == "user3"
        assert_integrity(db)
        assert_integrity(fresh)
        print("PASS: independent trash state, version trigger, combined log survives rename/deletion and integrity")


def write_guards():
    # Exercise SQL used by the real editor and revision restore, not copies
    # of their predicates. SQL-direct hiding leaves the lock in place so the
    # renewal and consume guards must themselves reject the old lease.
    acquire = query("src/edit_locks.rs","ACQUIRE_SQL")
    renew = query("src/edit_locks.rs","RENEW_SQL")
    consume = query("src/edit_locks.rs","CONSUME_SQL")
    restore = query("src/routes/pages.rs","RESTORE_GUARD_SQL")
    with database() as db:
        apply(db,MIGRATIONS)
        seed(db)
        db.execute("INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id) VALUES(2,1,'Page2','old',2)")
        db.execute("INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id) VALUES(2,2,'Page2','new',2)")
        db.execute("UPDATE page_edit_locks SET base_revision=2 WHERE page_id=2")
        db.execute("UPDATE pages SET is_hidden=1 WHERE id=2")
        db.commit()
        assert db.execute(renew,("+3 minutes",2,2,"2"*64)).fetchone() is None
        assert db.execute(consume,(2,2,"2"*64,2,"Page2")).fetchone() is None
        db.execute("DELETE FROM page_edit_locks WHERE page_id=2")
        assert db.execute(acquire,("f"*64,2,"+3 minutes",2,2,2,2)).fetchone() is None
        assert db.execute(restore,("Page2",2,2,2,1)).fetchone() is None
        assert db.execute(acquire,("f"*64,2,"+3 minutes",3,2,2,2)).fetchone() is not None
        assert db.execute(renew,("+3 minutes",2,3,"f"*64)).fetchone() is not None
        assert db.execute(consume,(2,3,"f"*64,2,"Page2")).fetchone() == (2,)
        assert db.execute(restore,("Page2",2,3,2,1)).fetchone() == (2,)
        db.execute("UPDATE pages SET is_hidden=0 WHERE id=2")
        assert db.execute(acquire,("e"*64,2,"+3 minutes",2,2,2,2)).fetchone() is not None
        db.commit()
        assert_integrity(db)
    print("PASS: actual acquire, renew, consume and restore SQL deny hidden-page writes to trusted users, allow staff")


def attachment_guards():
    publication = inline_query("src/attachment_publication.rs","SELECT p.effective_write_restricted,")
    preview = inline_query("src/routes/media.rs","SELECT a.file_name,t.storage_key,t.media_type,t.size_bytes")
    public_lookup = inline_query("src/attachments.rs","SELECT * FROM attachments WHERE id = ? AND file_name =").strip()
    with database() as db:
        apply(db,MIGRATIONS)
        seed(db)
        db.execute("""INSERT INTO attachments(id,owner_page_id,file_name,active_storage_key,
            active_media_type,active_size_bytes,active_uploaded_at,active_uploaded_by)
            VALUES(7,2,'shared.png',?,'image/png',100,CURRENT_TIMESTAMP,2)""",("a"*64,))
        db.execute("""INSERT INTO attachment_trash(id,attachment_id,storage_key,media_type,
            size_bytes,uploaded_at) VALUES(5,7,?,'image/png',90,CURRENT_TIMESTAMP)""",("b"*64,))
        db.execute("INSERT INTO attachment_references VALUES(3,7,'shared.png')")
        db.commit()
        original = db.execute(public_lookup,(7,"shared.png")).fetchone()
        assert db.execute(publication,(2,2)).fetchone() == (0,"user")
        assert db.execute(preview,(2,5)).fetchone() is not None
        db.execute("UPDATE pages SET is_hidden=1 WHERE id=2")
        assert db.execute(publication,(2,2)).fetchone() == (1,"user")
        assert db.execute(publication,(3,2)).fetchone() == (1,"staff")
        assert db.execute(preview,(2,5)).fetchone() is None
        assert db.execute(preview,(3,5)).fetchone() is not None
        assert db.execute(public_lookup,(7,"shared.png")).fetchone() == original
        assert db.execute("SELECT * FROM attachment_references WHERE attachment_id=7").fetchall() == [(3,7,"shared.png")]
        db.commit()
        assert_integrity(db)
    print("PASS: actual attachment management/preview permission SQL, stable public lookup and shared reference")


def concurrent_forms():
    # Two connections read the same form version. The first writer wins; the
    # second cannot replay the stale confirmation even if the state later
    # returns to its original value.
    with tempfile.TemporaryDirectory() as directory:
        path = str(Path(directory) / "visibility.db")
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
    write_guards()
    attachment_guards()
