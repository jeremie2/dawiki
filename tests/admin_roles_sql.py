"""Migration, guarded role mutation and log SQL; isolated SQLite databases."""
import re
import hashlib
from pathlib import Path
from admin_activity_sql import constant
from metadata_migrations import apply, assert_integrity, database, must_reject

ROOT = Path(__file__).resolve().parents[1]
NAME = "20261229193000_create_admin_role_log.sql"
MIGRATIONS = sorted((ROOT / "migrations").glob("*.sql"))
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1
AUTH = (ROOT / "src/routes/auth.rs").read_text()
LIVE = re.search(r'const ADMIN_SESSION_SQL: &str = "([^"]+)";', AUTH).group(1)
UPDATE = constant("UPDATE_ROLE_SQL")
INSERT = constant("INSERT_ROLE_LOG_SQL")
LOG = constant("LOG_SQL")
COUNT = constant("LOG_COUNT_SQL")


def main():
    with database() as db:
        apply(db, OLD)
        db.execute("""INSERT INTO users(id,nickname,email,role) VALUES
            (1,'editor','editor@example.invalid','user'),
            (2,'staff','staff@example.invalid','staff'),
            (3,'admin','admin@example.invalid','admin'),
            (4,'otheradmin','other@example.invalid','admin')""")
        db.executemany("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(?,?,'2099-01-01 00:00:00')",
                       [(i, hashlib.sha256(str(i).encode()).hexdigest()) for i in range(1, 5)])
        db.commit()
        before = {t: db.execute(f"SELECT * FROM {t} ORDER BY id").fetchall() for t in ("users", "user_sessions")}
        apply(db, NEW)
        assert before == {t: db.execute(f"SELECT * FROM {t} ORDER BY id").fetchall() for t in before}
        assert db.execute("SELECT COUNT(*) FROM admin_role_changes").fetchone() == (0,)
        assert_integrity(db)
        print("PASS: additive log migration preserves users and sessions")
        # The current live admin query and combined log rely on the later
        # moderation migrations; the original upgrade assertion above remains.
        apply(db, [p for p in MIGRATIONS if NAME < p.name <= "20261231230000_add_site_moderation_controls.sql"])
        assert db.execute(COUNT).fetchone() == (0,)

        def live(actor, token):
            return db.execute(LIVE, (actor, hashlib.sha256(str(token).encode()).hexdigest())).fetchone()[0]

        assert live(3, 3) and not live(1, 1) and not live(2, 2) and not live(3, 4)
        db.execute("UPDATE user_sessions SET expires_at='2000-01-01 00:00:00' WHERE user_id=4")
        assert not live(4, 4)
        db.execute("UPDATE users SET role='staff' WHERE id=3")
        assert not live(3, 3)
        db.execute("UPDATE users SET role='admin' WHERE id=3")
        db.commit()

        for new, target, old, actor in [
            ("admin", 1, "user", 3), ("user", 4, "admin", 3),
            ("user", 3, "admin", 3), ("staff", 1, "staff", 3),
            ("staff", 1, "user", 1), ("user", 1, "user", 3),
        ]:
            assert db.execute(UPDATE, (new, target, old, actor)).rowcount == 0
        db.rollback()
        for row in [(3,3,"user","staff",None), (3,1,"user","user",None),
                    (3,1,"user","admin",None), (3,1,"admin","user",None),
                    (999,1,"user","staff",None), (3,999,"user","staff",None),
                    (3,1,"user","staff","x"*251)]:
            must_reject(db, INSERT, row)
        print("PASS: live admin session/role/expiry check, SQL transition guard and log constraints")

        db.commit()
        # Failure while inserting the log must roll the role change back.
        db.execute("BEGIN IMMEDIATE")
        assert db.execute(UPDATE, ("staff", 1, "user", 3)).rowcount == 1
        db.execute(INSERT, (3,1,"user","staff","temporary"))
        db.rollback()
        assert db.execute("SELECT role FROM users WHERE id=1").fetchone() == ("user",)
        assert db.execute(COUNT).fetchone() == (0,)
        db.execute("BEGIN IMMEDIATE")
        assert db.execute(UPDATE, ("staff", 1, "user", 3)).rowcount == 1
        db.execute(INSERT, (3,1,"user","staff","first"))
        db.commit()
        assert db.execute("SELECT role FROM users WHERE id=1").fetchone() == ("staff",)
        assert db.execute(UPDATE, ("staff", 1, "user", 3)).rowcount == 0
        db.rollback()
        db.execute("BEGIN IMMEDIATE")
        assert db.execute(UPDATE, ("user", 1, "staff", 3)).rowcount == 1
        db.execute(INSERT, (3,1,"staff","user",None))
        db.commit()
        assert db.execute(LOG, (50,0)).fetchall()[0][:7] == (3,"admin",1,"editor","staff","user",None)
        assert db.execute(COUNT).fetchone() == (2,)
        assert db.execute("SELECT role FROM users WHERE id=1").fetchone() == ("user",)
        # Both identities remain attributable; deletion must be explicitly designed later.
        must_reject(db, "DELETE FROM users WHERE id=1")
        must_reject(db, "DELETE FROM users WHERE id=3")
        assert_integrity(db)
        print("PASS: role and audit record commit/rollback together; stale updates and identity deletion rejected")


if __name__ == "__main__":
    main()
