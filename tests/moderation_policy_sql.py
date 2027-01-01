"""Regression tests of the real migration and Rust policy queries, no binary needed."""
from itertools import product
from pathlib import Path
import re

from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject

ROOT = Path(__file__).resolve().parents[1]
NAME = "20261231120000_add_moderation_policy.sql"
MIGRATIONS = sorted((ROOT / "migrations").glob("*.sql"))
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1
MODULE = (ROOT / "src/moderation.rs").read_text(encoding="utf-8")


def constant(name):
    return re.search(r'const ' + name + r': &str = "([^"]+)";', MODULE).group(1)


SITE = constant("SITE_POLICY_SQL")
ACCOUNT = constant("ACCOUNT_POLICY_SQL")
SESSION = constant("LIVE_SESSION_POLICY_SQL")


def seed(db):
    db.execute("""INSERT INTO users(id,nickname,email,role,created_at,password_hash,last_login_at)
        VALUES(2,'trusted','trusted@example.invalid','user','2026-01-01 00:00:00','private-hash',NULL),
              (3,'staff','staff@example.invalid','staff','2026-01-01 00:00:00',NULL,'2026-01-02 00:00:00'),
              (4,'admin','admin@example.invalid','admin','2026-01-01 00:00:00',NULL,NULL)""")
    for user in [2, 3, 4]:
        db.execute("""INSERT INTO user_sessions(user_id,token_hash,expires_at)
            VALUES(?,?,'2099-01-01 00:00:00')""", (user, f"session-{user}"))
    db.execute("""INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role)
        VALUES(4,3,'user','staff')""")
    db.commit()


def original_columns(db, table):
    cols = [row[1] for row in db.execute(f"PRAGMA table_info({table})")]
    return ",".join(cols)


def test_upgrade(fresh, db):
    apply(fresh, OLD + NEW)
    apply(db, OLD)
    legacy_fixture(db)
    seed(db)
    # Compare original columns, including private fields without printing them.
    tables = ["users", "user_sessions", "pages", "page_revisions", "page_edit_locks",
              "admin_role_changes"]
    cols = {table: original_columns(db, table) for table in tables}
    before = {table: db.execute(f"SELECT {cols[table]} FROM {table} ORDER BY id"
                               if table != "page_edit_locks" else
                               f"SELECT {cols[table]} FROM {table} ORDER BY page_id").fetchall()
              for table in tables}
    apply(db, NEW)
    for table in tables:
        order = "page_id" if table == "page_edit_locks" else "id"
        assert db.execute(f"SELECT {cols[table]} FROM {table} ORDER BY {order}").fetchall() == before[table]

    assert db.execute("SELECT id,is_trusted,moderation_state,suspended_until FROM users ORDER BY id").fetchall() == [
        (1, 0, "active", None), (2, 0, "active", None),
        (3, 0, "active", None), (4, 0, "active", None)]
    assert db.execute(SITE).fetchone() == (0, 1, 1)
    assert db.execute(ACCOUNT, (1,)).fetchone() == (1, "user", 0, "active", None, "active", 1, 1)
    assert db.execute(SESSION, (1, "session")).fetchone() == db.execute(ACCOUNT, (1,)).fetchone()
    assert db.execute(ACCOUNT, (999,)).fetchone() is None
    for conn in [fresh, db]:
        assert_integrity(conn)
    assert fresh.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall() == (
        db.execute("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name").fetchall())
    print("PASS: fresh/upgrade schema, default policy, original users/sessions/locks/revisions/role log intact")


def test_constraints(db):
    for sql, params in [
        ("UPDATE users SET is_trusted=? WHERE id=1", (2,)),
        ("UPDATE users SET is_trusted=? WHERE id=1", (None,)),
        ("UPDATE users SET moderation_state=? WHERE id=1", ("unknown",)),
        ("UPDATE users SET moderation_state='suspended' WHERE id=1", ()),
        ("UPDATE users SET suspended_until='2099-01-01 00:00:00' WHERE id=1", ()),
        ("UPDATE users SET moderation_state='suspended',suspended_until='invalid' WHERE id=1", ()),
        ("UPDATE users SET moderation_state='suspended',suspended_until='2099-01-01' WHERE id=1", ()),
        ("UPDATE users SET moderation_state='blocked',suspended_until='2099-01-01 00:00:00' WHERE id=1", ()),
        ("UPDATE users SET moderation_state='blocked' WHERE id=4", ()),
        ("UPDATE users SET moderation_state='suspended',suspended_until='2099-01-01 00:00:00' WHERE id=4", ()),
        ("INSERT INTO wiki_moderation_settings(id) VALUES(2)", ()),
        ("INSERT INTO wiki_moderation_settings(id) VALUES(1)", ()),
        ("UPDATE wiki_moderation_settings SET emergency_level=?", (-1,)),
        ("UPDATE wiki_moderation_settings SET emergency_level=?", (4,)),
        ("UPDATE wiki_moderation_settings SET emergency_level=?", (1.5,)),
        ("UPDATE wiki_moderation_settings SET emergency_level=?", (None,)),
        ("UPDATE wiki_moderation_settings SET public_registration_enabled=?", (2,)),
        ("UPDATE wiki_moderation_settings SET public_registration_enabled=?", (None,)),
    ]:
        must_reject(db, sql, params)
    db.execute("UPDATE users SET moderation_state='blocked' WHERE id=1")
    must_reject(db, "UPDATE users SET role='admin' WHERE id=1")
    db.rollback()
    assert_integrity(db)
    print("PASS: invalid states, inconsistent or noncanonical deadlines, settings and admin sanctions rejected")


def test_matrix(db):
    tested = 0
    for level, enabled in product(range(4), (0, 1)):
        db.execute("UPDATE wiki_moderation_settings SET emergency_level=?,public_registration_enabled=?",
                   (level, enabled))
        assert db.execute(SITE).fetchone() == (level, enabled, int(level == 0 and enabled))
        # Use the same non-admin account for each combination; role changes and
        # trust are independent, and individual sanctions take precedence.
        for role, trusted, (state, deadline, effective) in product(
            ("user", "staff", "admin"), (0, 1),
            [("active", None, "active"),
             ("suspended", "2099-01-01 00:00:00", "suspended"),
             ("suspended", "2000-01-01 00:00:00", "active"),
             ("blocked", None, "blocked")],
        ):
            if role == "admin" and state != "active":
                continue
            db.execute("UPDATE users SET role=?,is_trusted=?,moderation_state=?,suspended_until=? WHERE id=1",
                       (role, trusted, state, deadline))
            allowed = [
                True,
                role in ("staff", "admin") or bool(trusted),
                role in ("staff", "admin"),
                role == "admin",
            ][level]
            can_login = effective == "active"
            policy = (1, role, trusted, state, deadline, effective, int(can_login), int(can_login and allowed))
            assert db.execute(ACCOUNT, (1,)).fetchone() == policy
            assert db.execute(SESSION, (1, "session")).fetchone() == (policy if can_login else None)
            assert db.execute(SESSION, (1, "session-2")).fetchone() is None
            tested += 1
    db.rollback()
    print(f"PASS: {tested} combinations of emergency level, registration, role, trust and individual sanction")


def test_live_session_and_expiry(db):
    db.execute("UPDATE users SET moderation_state='suspended',suspended_until=CURRENT_TIMESTAMP WHERE id=1")
    policy = db.execute(ACCOUNT, (1,)).fetchone()
    assert policy[3] == "suspended" and policy[5:] == ("active", 1, 1)
    assert db.execute(SESSION, (1, "session")).fetchone() == policy
    # Reading an expired suspension does not mutate the stored record.
    assert db.execute("SELECT moderation_state FROM users WHERE id=1").fetchone() == ("suspended",)
    db.execute("UPDATE user_sessions SET expires_at=CURRENT_TIMESTAMP WHERE user_id=1")
    assert db.execute(SESSION, (1, "session")).fetchone() is None
    db.execute("DELETE FROM user_sessions WHERE user_id=4")
    assert db.execute(SESSION, (4, "session-4")).fetchone() is None
    db.rollback()

    db.execute("DELETE FROM wiki_moderation_settings")
    assert db.execute(SITE).fetchone() is None
    assert db.execute(ACCOUNT, (4,)).fetchone() is None
    assert db.execute(SESSION, (4, "session-4")).fetchone() is None
    db.rollback()
    assert db.execute(SITE).fetchone() == (0, 1, 1)
    assert_integrity(db)
    print("PASS: expiration boundary, exact session, revocation and missing settings fail closed")


def main():
    with database() as fresh, database() as db:
        test_upgrade(fresh, db)
        test_constraints(db)
        test_matrix(db)
        test_live_session_and_expiry(db)


if __name__ == "__main__":
    main()
