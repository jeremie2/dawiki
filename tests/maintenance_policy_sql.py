"""Actual migration and access/registration/session queries, disposable DBs."""
from contextlib import closing
from itertools import product
from pathlib import Path
import re
import sqlite3
import tempfile

from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject

ROOT = Path(__file__).resolve().parents[1]
NAME = "20270101220000_add_maintenance_mode.sql"
MIGRATIONS = sorted((ROOT / "migrations").glob("*.sql"))
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1


def query(module, name):
    return re.search(r'const ' + name + r': &str = "([^"]+)";',
                     (ROOT / module).read_text()).group(1)


ACCESS = query("src/routes/maintenance.rs", "ACCESS_SQL")
SESSION = query("src/moderation.rs", "LIVE_SESSION_POLICY_SQL")
ACCOUNT = query("src/moderation.rs", "ACCOUNT_POLICY_SQL")
SITE = query("src/moderation.rs", "SITE_POLICY_SQL")
REGISTER = query("src/routes/auth.rs", "REGISTER_SQL")
TABLES = ("users", "user_sessions", "pages", "page_revisions", "page_edit_locks",
          "wiki_moderation_settings", "admin_site_moderation_changes")


def original_snapshot(db, columns):
    return {t: db.execute(f"SELECT {cols} FROM {t} ORDER BY 1").fetchall()
            for t, cols in columns.items()}


def seed(db):
    legacy_fixture(db)
    for id, role, trusted in [(2, "user", 1), (3, "staff", 0), (4, "admin", 0),
                              (5, "user", 1)]:
        db.execute("INSERT INTO users(id,nickname,email,role,is_trusted) VALUES(?,?,?,?,?)",
                   (id, f"user{id}", f"user{id}@example.invalid", role, trusted))
        db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(?,?,'2099-01-01 00:00:00')",
                   (id, f"session-{id}"))
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(?,?,?,'test')",
                   (id, f"Page{id}", f"Page{id}"))
        db.execute("""INSERT INTO page_edit_locks(page_id,user_id,lock_token_hash,base_revision,expires_at)
                      VALUES(?,?,?,1,'2099-01-01 00:00:00')""", (id, id, str(id)*64))
    db.execute("UPDATE users SET moderation_state='blocked' WHERE id=5")
    db.commit()


def upgrade_and_matrix():
    with database() as db, database() as fresh:
        apply(db, OLD)
        seed(db)
        columns = {t: ",".join(r[1] for r in db.execute(f"PRAGMA table_info({t})")) for t in TABLES}
        before = original_snapshot(db, columns)
        apply(db, NEW)
        apply(fresh, OLD + NEW)
        assert before == original_snapshot(db, columns)
        assert db.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall() == (
            fresh.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall())
        assert db.execute(ACCESS, (None,)).fetchone()[0::2] == (0, 0)
        assert db.execute(ACCESS, ("session-4",)).fetchone()[0::2] == (0, 0)
        for col, value in [("maintenance_enabled", 2), ("maintenance_enabled", None),
                           ("maintenance_version", -1), ("maintenance_version", 1.5),
                           ("maintenance_message", "x"*2001), ("maintenance_message", ""),
                           ("maintenance_message", "   "), ("maintenance_message", "a\0b")]:
            must_reject(db, f"UPDATE wiki_moderation_settings SET {col}=?", (value,))
        print("PASS: additive upgrade, fresh schema, constraints and untouched existing data")

        for level, preference, enabled in product(range(4), (0,1), (0,1)):
            db.execute("SAVEPOINT combination")
            db.execute("""UPDATE wiki_moderation_settings SET emergency_level=?,
                          public_registration_enabled=?,maintenance_enabled=?""",
                       (level, preference, enabled))
            registration = int(level == 0 and preference and not enabled)
            assert db.execute(SITE).fetchone() == (level, preference, registration)
            assert db.execute(REGISTER, ("newaccount", "new@example.invalid", "hash")).rowcount == registration
            for id, token in [(1,"session"), (2,"session-2"), (3,"session-3"),
                              (4,"session-4"), (5,"session-5")]:
                allowed = id == 4 or (
                    not enabled and id != 5 and
                    (level == 0 or level == 1 and id in (2,3) or level == 2 and id == 3))
                login = id == 4 or (not enabled and id != 5)
                policy = db.execute(ACCOUNT,(id,)).fetchone()
                assert policy[-2:] == (int(login),int(allowed))
                assert db.execute(SESSION,(id,token)).fetchone() == (policy if login else None)
                assert db.execute(ACCESS,(token,)).fetchone()[0::2] == (enabled,int(enabled and id==4))
            assert db.execute(ACCESS,("unrecognized",)).fetchone()[0::2] == (enabled,0)
            db.execute("ROLLBACK TO combination")
            db.execute("RELEASE combination")
        print("PASS: all 16 combinations of maintenance, emergency and registration preferences")

        db.commit()
        db.execute("BEGIN IMMEDIATE")
        db.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=1,maintenance_message='Test'")
        assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(4,)]
        db.rollback()
        assert before == original_snapshot(db, columns)
        db.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=1")
        db.commit()
        assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(4,)]
        assert db.execute("SELECT * FROM user_sessions ORDER BY 1").fetchall() == before["user_sessions"]
        # Exact identity and expiry; demoting the live admin immediately blocks access.
        db.execute("UPDATE users SET role='staff' WHERE id=4")
        assert db.execute(ACCESS,("session-4",)).fetchone()[0::2] == (1,0)
        db.execute("UPDATE users SET role='admin' WHERE id=4")
        db.execute("UPDATE user_sessions SET expires_at=CURRENT_TIMESTAMP WHERE user_id=4")
        assert db.execute(ACCESS,("session-4",)).fetchone()[0::2] == (1,0)
        db.rollback()
        db.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=0")
        assert db.execute(SESSION,(1,"session")).fetchone()[-2:] == (1,1)
        assert db.execute("SELECT * FROM user_sessions ORDER BY 1").fetchall() == before["user_sessions"]
        assert db.execute("SELECT * FROM page_revisions ORDER BY 1").fetchall() == before["page_revisions"]
        assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(4,)]
        db.execute("DELETE FROM wiki_moderation_settings")
        assert db.execute(ACCESS,(None,)).fetchone() is None
        assert db.execute(SESSION,(4,"session-4")).fetchone() is None
        db.rollback()
        assert_integrity(db)
        assert_integrity(fresh)
        print("PASS: atomic lock release/rollback, exact admin session, expiry, reopening and fail closed")


def race():
    # A preflight before activation cannot authorize a later guarded write.
    with tempfile.TemporaryDirectory() as directory:
        path = str(Path(directory) / "race.db")
        with closing(sqlite3.connect(path, timeout=0)) as admin, closing(sqlite3.connect(path, timeout=0)) as writer:
            for connection in (admin, writer):
                connection.execute("PRAGMA foreign_keys=ON")
            apply(admin, MIGRATIONS)
            seed(admin)
            assert writer.execute(SESSION,(1,"session")).fetchone()[-1] == 1
            admin.execute("BEGIN IMMEDIATE")
            admin.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=1")
            try:
                writer.execute("BEGIN IMMEDIATE")
            except sqlite3.OperationalError as error:
                assert "locked" in str(error)
            else:
                raise AssertionError("Write guard bypassed")
            admin.commit()
            writer.execute("BEGIN IMMEDIATE")
            assert writer.execute(SESSION,(1,"session")).fetchone() is None
            assert writer.execute(REGISTER,("lateuser","late@example.invalid","hash")).rowcount == 0
            assert writer.execute(SESSION,(4,"session-4")).fetchone()[-1] == 1
            writer.commit()
            assert_integrity(admin)
    print("PASS: competing real SQLite connections, stale write and registration preflights blocked")


if __name__ == "__main__":
    upgrade_and_matrix()
    race()
