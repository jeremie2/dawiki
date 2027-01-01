"""Actual administrative maintenance SQL: schema, audit, atomicity and versions."""
import sqlite3

from admin_activity_sql import constant, MIGRATIONS
from metadata_migrations import apply, assert_integrity, database, must_reject
from maintenance_policy_sql import seed, query, ACCESS, SESSION

NAME = "20270101230000_create_admin_maintenance_log.sql"
SETTINGS = constant("MAINTENANCE_SETTINGS_SQL")
UPDATE = constant("UPDATE_MAINTENANCE_SQL")
INSERT = constant("INSERT_MAINTENANCE_LOG_SQL")
LOG = constant("LOG_SQL")
COUNT = constant("LOG_COUNT_SQL")
SITE = query("src/moderation.rs", "SITE_SETTINGS_SQL")
ADMIN = query("src/routes/auth.rs", "ADMIN_SESSION_SQL")
DEFAULT = "Il wiki è temporaneamente indisponibile per interventi di manutenzione."
MESSAGE = "Intervento temporaneo <b>test</b>\nTorneremo presto."


def main():
    with database() as db, database() as fresh:
        apply(db, [p for p in MIGRATIONS if p.name < NAME])
        seed(db)
        db.execute("""UPDATE wiki_moderation_settings SET
            emergency_level=1,public_registration_enabled=0,version=5,public_notice='Forum'""")
        db.execute("INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role) VALUES(4,3,'user','staff')")
        db.commit()
        tables = ("wiki_moderation_settings", "users", "user_sessions", "pages", "page_revisions", "page_edit_locks",
                  "admin_role_changes")
        before = {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        apply(db, [p for p in MIGRATIONS if p.name == NAME])
        apply(fresh, MIGRATIONS)
        assert before == {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        # Current combined audit also includes page-protection events.
        apply(db, [p for p in MIGRATIONS if p.name > NAME])
        before = {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        assert db.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall() == (
            fresh.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall())
        assert db.execute(SETTINGS).fetchone() == (0,DEFAULT,0)
        assert db.execute(SITE).fetchone() == (1,0,0,5,"Forum",0)
        assert db.execute(COUNT).fetchone() == (1,)
        for payload in [
            (4,0,0,DEFAULT,DEFAULT,None),
            (999,0,1,DEFAULT,MESSAGE,None),
            (4,0,2,DEFAULT,MESSAGE,None),
            (4,0,1,DEFAULT,"",None),
            (4,0,1,DEFAULT,"x"*2001,None),
            (4,0,1,DEFAULT,"null\0text",None),
            (4,0,1,DEFAULT,MESSAGE,"x"*251),
            (4,0,1,DEFAULT,MESSAGE,"bad\nreason"),
        ]:
            must_reject(db, INSERT, payload)
        for payload in [(2,MESSAGE,0),(1,"",0),(1,"x"*2001,0)]:
            must_reject(db, UPDATE, payload)
        assert db.execute(UPDATE,(0,DEFAULT,0)).rowcount == 0
        assert db.execute(UPDATE,(1,MESSAGE,9)).rowcount == 0
        db.commit()
        print("PASS: additive audit migration, original data intact, constraints and no-op/stale SQL")

        # Activation and its lock trigger must roll back on an audit failure.
        db.execute("""CREATE TRIGGER fail_maintenance BEFORE INSERT ON admin_maintenance_changes
            BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
        db.commit()
        db.execute("BEGIN IMMEDIATE")
        assert db.execute(ADMIN,(4,"session-4")).fetchone() == (1,)
        assert db.execute(UPDATE,(1,MESSAGE,0)).rowcount == 1
        assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(4,)]
        try:
            db.execute(INSERT,(4,0,1,DEFAULT,MESSAGE,"repair"))
        except sqlite3.IntegrityError as error:
            assert "test rollback" in str(error)
        else:
            raise AssertionError("Audit failure was not simulated")
        db.rollback()
        assert before == {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        assert db.execute(COUNT).fetchone() == (1,)
        db.execute("DROP TRIGGER fail_maintenance")
        db.commit()

        def apply_change(enabled, message, reason=None):
            db.execute("BEGIN IMMEDIATE")
            assert db.execute(ADMIN,(4,"session-4")).fetchone() == (1,)
            old_enabled,old_message,version = db.execute(SETTINGS).fetchone()
            assert db.execute(UPDATE,(enabled,message,version)).rowcount == 1
            db.execute(INSERT,(4,old_enabled,enabled,old_message,message,reason))
            db.commit()

        apply_change(1,MESSAGE,"repair")
        assert db.execute(SETTINGS).fetchone() == (1,MESSAGE,1)
        assert db.execute(SITE).fetchone() == (1,0,0,5,"Forum",1)
        assert db.execute(ACCESS,("session-4",)).fetchone() == (1,MESSAGE,1)
        assert db.execute(SESSION,(1,"session")).fetchone() is None
        assert db.execute(ADMIN,(3,"session-3")).fetchone() == (0,)
        assert db.execute(ADMIN,(4,"wrong-session")).fetchone() == (0,)
        assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(4,)]
        apply_change(1,"New notice")
        apply_change(0,DEFAULT)
        assert db.execute(SETTINGS).fetchone() == (0,DEFAULT,3)
        assert db.execute(UPDATE,(1,MESSAGE,0)).rowcount == 0
        assert db.execute(UPDATE,(0,DEFAULT,3)).rowcount == 0
        assert db.execute(SITE).fetchone() == (1,0,0,5,"Forum",0)
        assert db.execute("SELECT * FROM user_sessions ORDER BY 1").fetchall() == before["user_sessions"]
        assert db.execute("SELECT * FROM page_revisions ORDER BY 1").fetchall() == before["page_revisions"]
        assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(4,)]
        db.commit()
        entries = db.execute(LOG,(50,0)).fetchall()
        assert db.execute(COUNT).fetchone() == (4,)
        maint = [e for e in entries if e[8] == "maintenance"]
        assert len(maint) == 3
        assert all(e[:4] == (4,"user4",None,None) and e[9:21] == (None,)*12 for e in maint)
        assert all(e[25:] == (None,)*4 for e in maint)
        assert [e[21:25] for e in maint] == [
            (1,0,"New notice",DEFAULT), (1,1,MESSAGE,"New notice"), (0,1,DEFAULT,MESSAGE),
        ]
        assert [e[6] for e in maint] == [None,None,"repair"]
        assert len(db.execute(LOG,(2,0)).fetchall()) == 2
        assert len(db.execute(LOG,(2,2)).fetchall()) == 2
        assert_integrity(db)
        assert_integrity(fresh)
        print("PASS: actual admin/session guard, atomic audit/lock rollback, message-only change, ABA, independence, combined log")


if __name__ == "__main__":
    main()
