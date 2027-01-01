"""Migration and real user-directory SQL (no Rust binary required)."""
import re
from pathlib import Path

from metadata_migrations import apply, assert_integrity, database

ROOT = Path(__file__).resolve().parents[1]
MIGRATIONS = sorted((ROOT / "migrations").glob("*.sql"))
NAME = "20261229110000_add_user_activity.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1
SOURCE = (ROOT / "src/routes/admin.rs").read_text()


def constant(name):
    return re.search(r'const ' + name + r': &str = "([^"]+)";', SOURCE).group(1)


COLUMNS = ("nickname", "role", "trust", "status", "created", "login", "activity", "count")
COUNT = constant("COUNT_SQL")
SELECT = constant("USERS_SQL")


def directory(db, q="", role="", sort="nickname", direction="ASC", offset=0, trust="", status=""):
    return db.execute(SELECT, (q, role, sort, direction.lower(), 50, offset, trust, status)).fetchall()


def main():
    with database() as db:
        apply(db, OLD)
        db.execute("""INSERT INTO users(id,nickname,email,role,created_at,password_hash)
            VALUES(1,'Beta','b@example.invalid','user','2026-01-02 00:00:00','private-hash'),
                  (2,'alpha','a@example.invalid','staff','2026-01-01 00:00:00',NULL),
                  (3,'a_b','c@example.invalid','admin','2026-01-03 00:00:00',NULL)""")
        db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(1,'private-token','2099-01-01 00:00:00')")
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(1,'Guide','Guide','text')")
        for number, (author, kind, date) in enumerate([
            (1, "content", "2026-01-04 00:00:00"),
            (1, "attachment", "2026-01-05 00:00:00"),
            (2, "rename", "2026-01-06 00:00:00"),
            (None, "content", "2026-01-07 00:00:00"),
        ], 1):
            db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id,revision_kind,created_at)
                VALUES(1,?,'Guide','text',?,?,?)""", (number, author, kind, date))
        db.commit()
        snapshots = {table: db.execute(f"SELECT * FROM {table} ORDER BY id").fetchall()
                     for table in ("users", "page_revisions", "user_sessions", "pages")}
        apply(db, NEW)
        assert all(row[-1] is None for row in db.execute("SELECT * FROM users"))
        assert [row[:-1] for row in db.execute("SELECT * FROM users ORDER BY id")] == snapshots["users"]
        for table in ("page_revisions", "user_sessions", "pages"):
            assert db.execute(f"SELECT * FROM {table} ORDER BY id").fetchall() == snapshots[table]
        assert_integrity(db)
        print("PASS: additive migration preserves existing users, sessions, pages, revisions; unknown logins remain NULL")

        apply(db, [p for p in MIGRATIONS if p.name > NAME])

        # Directory returns no credentials or email, includes all recorded kinds,
        # and handles inactive users and literal wildcard characters.
        rows = directory(db)
        assert [row[0] for row in rows] == ["a_b", "alpha", "Beta"]
        assert rows[0][3:7] == (None, 0, None, 3)
        assert rows[2][4:7] == (2, "2026-01-05 00:00:00", 1)
        assert [row[0] for row in directory(db, "ALP")] == ["alpha"]
        assert [row[0] for row in directory(db, "_")] == ["a_b"]
        assert directory(db, "%") == []
        assert [row[0] for row in directory(db, role="admin")] == ["a_b"]
        assert directory(db, q="' OR 1=1 --") == []
        expected = {
            "nickname": (["a_b", "alpha", "Beta"], ["Beta", "alpha", "a_b"]),
            "role": (["Beta", "alpha", "a_b"], ["a_b", "alpha", "Beta"]),
            "trust": (["a_b", "alpha", "Beta"], ["a_b", "alpha", "Beta"]),
            "status": (["a_b", "alpha", "Beta"], ["a_b", "alpha", "Beta"]),
            "created": (["alpha", "Beta", "a_b"], ["a_b", "Beta", "alpha"]),
            "login": (["a_b", "alpha", "Beta"], ["a_b", "alpha", "Beta"]),
            "activity": (["Beta", "alpha", "a_b"], ["alpha", "Beta", "a_b"]),
            "count": (["a_b", "alpha", "Beta"], ["Beta", "alpha", "a_b"]),
        }
        for sort in COLUMNS:
            for index, direction in enumerate(("ASC", "DESC")):
                assert [row[0] for row in directory(db, sort=sort, direction=direction)] == expected[sort][index]
        db.execute("UPDATE users SET last_login_at='2026-01-08 00:00:00' WHERE id=1")
        db.execute("DELETE FROM user_sessions WHERE user_id=1")
        db.execute("UPDATE users SET last_login_at='2026-01-09 00:00:00' WHERE id=2")
        assert [row[0] for row in directory(db, sort="login")] == ["Beta", "alpha", "a_b"]
        assert [row[0] for row in directory(db, sort="login", direction="DESC")] == ["alpha", "Beta", "a_b"]
        assert directory(db, "Beta")[0][3] == "2026-01-08 00:00:00"
        print("PASS: counts, nullable activity, login persistence after session deletion, filters and all sort modes")

        db.executemany("INSERT INTO users(nickname,email) VALUES(?,?)",
                       [(f"fixture{i:03}", f"fixture{i}@example.invalid") for i in range(55)])
        first, second = directory(db), directory(db, offset=50)
        assert len(first) == 50 and len(second) == 8
        assert len({r[0] for r in first + second}) == 58
        count = db.execute(COUNT, ("fixture", "user", "", "")).fetchone()[0]
        assert count == 55
        db.executemany("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id)
            VALUES(1,?,'Guide','text',2)""", [(n,) for n in range(5, 15)])
        assert [row[0] for row in directory(db, sort="count", direction="DESC")[:2]] == ["alpha", "Beta"]
        db.execute("DELETE FROM pages WHERE id=1")
        assert directory(db, "Beta")[0][4:7] == (0, None, 1)
        db.commit()
        assert_integrity(db)
        print("PASS: stable pagination, filtered total, deleted-page revisions are no longer counted")


if __name__ == "__main__":
    main()
