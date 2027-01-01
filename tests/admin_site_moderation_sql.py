"""Global moderation: actual migration, setting, registration and audit SQL."""
import re
import sqlite3
import tempfile
from contextlib import closing
from itertools import product
from pathlib import Path

from admin_activity_sql import constant, MIGRATIONS
from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject

NAME = "20261231230000_add_site_moderation_controls.sql"
UPDATE = constant("UPDATE_SITE_SQL")
INSERT = constant("INSERT_SITE_LOG_SQL")
RELEASE = constant("RELEASE_ALL_EXCLUDED_LOCKS_SQL")
ROLE = constant("UPDATE_ROLE_SQL")
RELEASE_ONE = constant("RELEASE_EXCLUDED_LOCKS_SQL")
LOG = constant("LOG_SQL")
COUNT = constant("LOG_COUNT_SQL")
ROOT = Path(__file__).resolve().parents[1]


def sql(path, name):
    return re.search(r'const ' + name + r': &str = "([^"]+)";',
                     (ROOT / path).read_text()).group(1)


SETTINGS = sql("src/moderation.rs", "SITE_SETTINGS_SQL")
REGISTER = sql("src/routes/auth.rs", "REGISTER_SQL")


def main():
    with database() as db:
        apply(db, [p for p in MIGRATIONS if p.name < NAME])
        legacy_fixture(db)
        db.execute("""INSERT INTO users(id,nickname,email,role,is_trusted) VALUES
            (2,'trusted','trusted@example.invalid','user',1),
            (3,'staff','staff@example.invalid','staff',0),
            (4,'admin','admin@example.invalid','admin',0),
            (5,'blocked','blocked@example.invalid','user',1)""")
        db.execute("UPDATE users SET moderation_state='blocked' WHERE id=5")
        for id in (2,3,4,5):
            db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(?,?,?,'test')",(id,f"Page{id}",f"Page{id}"))
            db.execute("INSERT INTO page_edit_locks(page_id,user_id,lock_token_hash,base_revision,acquired_at,expires_at) VALUES(?,?,?,1,CURRENT_TIMESTAMP,'2099-01-01 00:00:00')", (id,id,str(id)*64))
            db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(?,?,'2099-01-01 00:00:00')", (id,str(id)*64))
        db.execute("INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role) VALUES(4,3,'user','staff')")
        db.commit()
        tables = ("users", "user_sessions", "page_edit_locks", "pages", "page_revisions", "admin_role_changes")
        before = {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        apply(db, [p for p in MIGRATIONS if p.name == NAME])
        assert before == {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        # The current application queries include maintenance settings and the combined log.
        apply(db, [p for p in MIGRATIONS if p.name > NAME])

        def settings():
            return db.execute(SETTINGS).fetchone()[:5]

        def locks():
            return [r[0] for r in db.execute("SELECT user_id FROM page_edit_locks ORDER BY user_id")]

        assert settings() == (0,1,1,0,"")
        assert db.execute(COUNT).fetchone() == (1,)
        # Every settings/registration combination. The real INSERT gate does
        # not create even a pending account when public registration is closed.
        for level, enabled in product(range(4), (0,1)):
            db.execute("SAVEPOINT combination")
            db.execute("UPDATE wiki_moderation_settings SET emergency_level=?,public_registration_enabled=?", (level,enabled))
            assert settings()[:3] == (level,enabled,int(level==0 and enabled))
            assert db.execute(REGISTER,("newaccount","new@example.invalid","test-hash")).rowcount == int(level==0 and enabled)
            db.execute("ROLLBACK TO combination")
            db.execute("RELEASE combination")
        for invalid in [(-1,1,"",0),(4,1,"",0),(1,2,"",0),(1,1,"x"*501,0),(1,1,"line\nbreak",0)]:
            must_reject(db,UPDATE,invalid)
        assert db.execute(UPDATE,(0,1,"",0)).rowcount == 0
        assert db.execute(UPDATE,(1,1,"x",99)).rowcount == 0
        for row in [(4,0,0,1,1,"","",None),(4,0,4,1,1,"","",None),(999,0,1,1,1,"","",None)]:
            must_reject(db,INSERT,row)
        db.commit()
        print("PASS: additive settings migration, safe defaults, bounded data, real registration gate at all levels")

        def transition(level, enabled, notice, reason=None):
            old_level, old_pref, _, version, old_notice = settings()
            assert db.execute(UPDATE,(level,enabled,notice,version)).rowcount == 1
            db.execute(INSERT,(4,old_level,level,old_pref,enabled,old_notice,notice,reason))
            if level != old_level:
                db.execute(RELEASE)

        db.execute("BEGIN IMMEDIATE")
        transition(3,1,"Temporary")
        assert locks() == [4]
        db.rollback()
        assert settings() == (0,1,1,0,"") and locks() == [1,2,3,4,5]
        assert db.execute(COUNT).fetchone() == (1,)
        # Progressively restrict access; each transaction retains authorized
        # editors, preserves all sessions, and does not change individual state.
        db.execute("BEGIN IMMEDIATE")
        transition(1,1,"Contact the forum","emergency")
        db.commit()
        assert settings() == (1,1,0,1,"Contact the forum") and locks() == [2,3,4]
        assert db.execute(REGISTER,("newaccount","new@example.invalid","test-hash")).rowcount == 0
        transition(2,1,"Contact the forum")
        assert locks() == [3,4]
        # Role demotion while level 2 is active must free the new excluded lease.
        assert db.execute(ROLE,("user",3,"staff",4)).rowcount == 1
        db.execute(RELEASE_ONE,(3,))
        assert locks() == [4]
        db.execute(ROLE,("staff",3,"user",4))
        transition(3,1,"Contact the forum")
        assert locks() == [4]
        transition(3,0,"Wait for instructions")
        transition(0,0,"Wait for instructions")
        assert settings() == (0,0,0,5,"Wait for instructions")
        assert db.execute(REGISTER,("newaccount","new@example.invalid","test-hash")).rowcount == 0
        transition(0,1,"")
        assert settings() == (0,1,1,6,"")
        assert db.execute(UPDATE,(1,1,"",0)).rowcount == 0
        assert db.execute(REGISTER,("newaccount","new@example.invalid","test-hash")).rowcount == 1
        db.commit()
        assert db.execute("SELECT * FROM user_sessions ORDER BY 1").fetchall() == before["user_sessions"]
        assert db.execute("SELECT moderation_state,is_trusted FROM users WHERE id=5").fetchone() == ("blocked",1)
        assert db.execute("SELECT * FROM page_revisions ORDER BY id").fetchall() == before["page_revisions"]
        entries = db.execute(LOG,(50,0)).fetchall()
        assert len(entries) == 7 and len([e for e in entries if e[8]=="site"]) == 6
        site = next(e for e in entries if e[8]=="site" and e[15:17]==(0,1))
        assert site[2:4] == (None,None) and site[15:21] == (0,1,1,1,"","Contact the forum") and site[21:] == (None,)*8
        assert_integrity(db)
        print("PASS: atomic global changes, rollback, selective lease removal, sessions and roles preserved, preference restoration and combined audit")


def test_registration_race():
    # Separate database connections reproduce the preflight/hash/commit
    # window. The writer that gets BEGIN IMMEDIATE first defines the order.
    with tempfile.TemporaryDirectory() as directory:
        path = str(Path(directory) / "race.db")
        with closing(sqlite3.connect(path, timeout=0)) as gate, closing(sqlite3.connect(path, timeout=0)) as registration:
            for connection in (gate, registration):
                connection.execute("PRAGMA foreign_keys=ON")
            apply(gate, MIGRATIONS)
            gate.execute("INSERT INTO users(id,nickname,email,role) VALUES(1,'admin','admin@example.invalid','admin')")
            gate.commit()
            assert registration.execute(SETTINGS).fetchone()[2] == 1
            # A registration that already checked the open gate can't enter
            # the write transaction while the admin is changing the policy.
            gate.execute("BEGIN IMMEDIATE")
            assert gate.execute(UPDATE,(1,1,"",0)).rowcount == 1
            try:
                registration.execute("BEGIN IMMEDIATE")
            except sqlite3.OperationalError as error:
                assert "locked" in str(error)
            else:
                raise AssertionError("Registration bypassed the write guard")
            gate.execute(INSERT,(1,0,1,1,1,"","",None))
            gate.commit()
            registration.execute("BEGIN IMMEDIATE")
            assert registration.execute(SETTINGS).fetchone()[2] == 0
            assert registration.execute(REGISTER,("lateuser","late@example.invalid","hash")).rowcount == 0
            registration.commit()
            assert gate.execute("SELECT COUNT(*) FROM users").fetchone() == (1,)
            assert_integrity(gate)
    print("PASS: real competing SQLite connections, stale open-registration preflight cannot bypass closing the gate")


if __name__ == "__main__":
    main()
    test_registration_race()
