"""Actual moderation SQL, audit and session/lease transitions on isolated SQLite."""
from pathlib import Path
from admin_activity_sql import constant
from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject

ROOT = Path(__file__).resolve().parents[1]
NAME = "20261231150000_create_admin_moderation_log.sql"
MIGRATIONS = sorted((ROOT / "migrations").glob("*.sql"))
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1
UPDATE = constant("UPDATE_MODERATION_SQL")
INSERT = constant("INSERT_MODERATION_LOG_SQL")
REVOKE = constant("REVOKE_SESSIONS_SQL")
RELEASE = constant("RELEASE_LOCKS_SQL")
LOG = constant("LOG_SQL")
COUNT = constant("LOG_COUNT_SQL")


def main():
    with database() as db:
        apply(db, OLD)
        legacy_fixture(db)
        db.execute("""INSERT INTO users(id,nickname,email,role) VALUES
            (2,'staff','staff@example.invalid','staff'),
            (3,'admin','admin@example.invalid','admin'),
            (4,'otheradmin','other@example.invalid','admin')""")
        db.execute("INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role) VALUES(3,2,'user','staff')")
        db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(1,'second','2099-01-01 00:00:00')")
        db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(2,'staff-session','2099-01-01 00:00:00')")
        db.commit()
        original_users = db.execute("SELECT * FROM users ORDER BY id").fetchall()
        apply(db, NEW)
        assert [row[:-1] for row in db.execute("SELECT * FROM users ORDER BY id")] == original_users
        assert db.execute("SELECT moderation_version FROM users ORDER BY id").fetchall() == [(0,)] * 4
        apply(db, [p for p in MIGRATIONS if p.name > NAME])
        assert db.execute(COUNT).fetchone() == (1,)
        assert db.execute(LOG, (50, 0)).fetchone()[8] == "role"

        def state():
            return db.execute("SELECT moderation_state,suspended_until,moderation_version FROM users WHERE id=1").fetchone()

        def sessions():
            return db.execute("SELECT COUNT(*) FROM user_sessions WHERE user_id=1").fetchone()[0]

        def locks():
            return db.execute("SELECT COUNT(*) FROM page_edit_locks WHERE user_id=1").fetchone()[0]

        assert state() == ("active", None, 0) and sessions() == 2 and locks() == 1
        future = "2099-01-01 00:00:00"

        # Cannot sanction admin or self; stale version cannot overwrite.
        assert db.execute(UPDATE, ("blocked", None, 3, 0, 3)).rowcount == 0
        assert db.execute(UPDATE, ("blocked", None, 4, 0, 3)).rowcount == 0
        assert db.execute(UPDATE, ("blocked", None, 1, 1, 3)).rowcount == 0
        db.rollback()
        for row in [
            (3,3,"active",None,"blocked",None,None),
            (3,1,"active",None,"active",None,None),
            (3,1,"active",None,"suspended",None,None),
            (3,1,"active",None,"blocked",future,None),
            (3,1,"active",None,"blocked",None,"x"*251),
            (3,1,"suspended","invalid","active",None,None),
            (999,1,"active",None,"blocked",None,None),
        ]:
            must_reject(db, INSERT, row)
        db.commit()

        # All four mutations roll back together.
        db.execute("BEGIN IMMEDIATE")
        assert db.execute(UPDATE, ("suspended", future, 1, 0, 3)).rowcount == 1
        db.execute(INSERT, (3,1,"active",None,"suspended",future,"test"))
        db.execute(REVOKE, (1,))
        db.execute(RELEASE, (1,))
        assert sessions() == locks() == 0
        db.rollback()
        assert state() == ("active",None,0) and sessions() == 2 and locks() == 1
        assert db.execute(COUNT).fetchone() == (1,)

        db.execute("BEGIN IMMEDIATE")
        assert db.execute(UPDATE, ("suspended", future, 1, 0, 3)).rowcount == 1
        db.execute(INSERT, (3,1,"active",None,"suspended",future,"test"))
        db.execute(REVOKE, (1,))
        db.execute(RELEASE, (1,))
        db.commit()
        assert state() == ("suspended",future,1) and sessions() == locks() == 0
        assert db.execute("SELECT can_login,can_contribute FROM user_moderation_policy WHERE user_id=1").fetchone() == (0,0)
        assert db.execute("SELECT COUNT(*) FROM user_sessions WHERE user_id=2").fetchone() == (1,)
        assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE author_id=1").fetchone() == (2,)

        db.execute("BEGIN IMMEDIATE")
        assert db.execute(UPDATE, ("active", None, 1, 1, 3)).rowcount == 1
        db.execute(INSERT, (3,1,"suspended",future,"active",None,None))
        db.commit()
        assert state() == ("active",None,2) and sessions() == locks() == 0
        # A form opened before the suspension is stale even after reinstatement.
        assert db.execute(UPDATE, ("blocked",None,1,0,3)).rowcount == 0
        db.rollback()
        assert db.execute(COUNT).fetchone() == (3,)
        entries = db.execute(LOG, (50, 0)).fetchall()
        assert {e[8] for e in entries} == {"role","moderation"}
        sanctions = [e for e in entries if e[8] == "moderation"]
        assert [e[11] for e in sanctions] == ["active","suspended"]
        assert sanctions[1][12] == future and sanctions[1][6] == "test"
        assert_integrity(db)
        print("PASS: additive schema, protected admin, log constraints, transactional rollback, revocation, stale forms and combined log")


if __name__ == "__main__":
    main()
