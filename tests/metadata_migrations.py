"""Regression checks for the actual SQL migrations; disposable SQLite only."""
from pathlib import Path
import sqlite3

MIGRATIONS = sorted((Path(__file__).resolve().parents[1] / "migrations").glob("*.sql"))
METADATA = "20261206140000_add_page_metadata.sql"
PRO_SUPPORT = "20261206195000_add_ubuntu_pro_support.sql"
OLD = [p for p in MIGRATIONS if p.name < METADATA]
NEW = [p for p in MIGRATIONS if METADATA <= p.name <= PRO_SUPPORT]
assert [p.name for p in NEW] == [METADATA, PRO_SUPPORT]


def database():
    db = sqlite3.connect(":memory:")
    db.execute("PRAGMA foreign_keys = ON")
    assert db.execute("PRAGMA foreign_keys").fetchone() == (1,)
    return db


def apply(db, migrations):
    for path in migrations:
        db.executescript("BEGIN;\n" + path.read_text(encoding="utf-8") + "\nCOMMIT;")


def assert_integrity(db):
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []


def schema(db):
    return db.execute(
        "SELECT type, name, sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type, name"
    ).fetchall()


def must_reject(db, sql, parameters=()):
    db.execute("SAVEPOINT invalid_input")
    try:
        db.execute(sql, parameters)
    except sqlite3.IntegrityError:
        pass
    else:
        raise AssertionError(f"Constraint failed to reject: {sql} {parameters}")
    finally:
        db.execute("ROLLBACK TO invalid_input")
        db.execute("RELEASE invalid_input")


def assert_catalog(db):
    rows = db.execute(
        "SELECT version FROM ubuntu_releases ORDER BY released_on"
    ).fetchall()
    assert len(rows) >= 45
    assert rows[0] == ("4.10",)
    assert ("26.10",) in rows
    assert db.execute(
        "SELECT standard_support_ends_on, pro_support_ends_on FROM ubuntu_releases WHERE version = '20.04'"
    ).fetchone() == ("2025-06-01", "2030-06-01")
    assert db.execute(
        "SELECT COUNT(*) FROM ubuntu_releases WHERE is_lts=0 AND pro_support_ends_on IS NOT NULL"
    ).fetchone() == (0,)


def legacy_fixture(db):
    db.execute("INSERT INTO users(id,nickname,email,role) VALUES (1,'ciao','ciao@example.invalid','user')")
    db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES (1,'session','2099-01-01 00:00:00')")
    db.execute(
        "INSERT INTO pages(id,path,title,markdown,created_at,updated_at,is_protected) VALUES "
        "(1,'Hardware/Video','Video','[UBU 24.04]\\n[IND]','2026-01-01','2026-02-01',1)"
    )
    db.executemany(
        "INSERT INTO page_revisions(id,page_id,revision_number,title,markdown,author_id,created_at,comment) VALUES (?,?,?,?,?,?,?,?)",
        [
            (10, 1, 1, "Video", "Prima", 1, "2026-01-01", None),
            (11, 1, 2, "Video", "[UBU 24.04]\\n[IND]", 1, "2026-02-01", "Seconda"),
        ],
    )
    db.execute(
        "INSERT INTO page_edit_locks(page_id,user_id,lock_token_hash,base_revision,acquired_at,expires_at) VALUES (1,1,?,2,'2026-12-07 09:00:00','2099-01-01 00:00:00')",
        ("a" * 64,),
    )
    db.commit()


def snapshot(db):
    result = {}
    for table in ("pages", "page_revisions", "users", "user_sessions", "page_edit_locks"):
        columns = [r[1] for r in db.execute(f"PRAGMA table_info({table})") if r[1] != "forum_topic_id"]
        result[table] = db.execute(
            f"SELECT {','.join(columns)} FROM {table} ORDER BY 1"
        ).fetchall()
    return result


def main():
    with database() as fresh, database() as upgraded:
        apply(fresh, OLD + NEW)
        assert_catalog(fresh)
        assert_integrity(fresh)
        print("PASS: fresh database (complete migration chain)")

        apply(upgraded, OLD)
        legacy_fixture(upgraded)
        before = snapshot(upgraded)
        apply(upgraded, NEW[:1])
        assert snapshot(upgraded) == before
        for table in ("pages", "page_revisions"):
            assert upgraded.execute(f"SELECT COUNT(*) FROM {table} WHERE forum_topic_id IS NOT NULL").fetchone() == (0,)
        for table in ("page_ubuntu_releases", "page_revision_ubuntu_releases"):
            assert upgraded.execute(f"SELECT COUNT(*) FROM {table}").fetchone() == (0,)
        # Existing metadata survives the subsequent Pro/ESM migration.
        upgraded.execute("UPDATE pages SET forum_topic_id=123 WHERE id=1")
        upgraded.execute("UPDATE page_revisions SET forum_topic_id=123 WHERE id=11")
        upgraded.execute("INSERT INTO page_ubuntu_releases VALUES (1,'24.04')")
        upgraded.execute("INSERT INTO page_revision_ubuntu_releases VALUES (11,'24.04')")
        upgraded.commit()
        apply(upgraded, NEW[1:])
        assert snapshot(upgraded) == before
        assert schema(fresh) == schema(upgraded)
        assert_catalog(upgraded)
        assert upgraded.execute("SELECT forum_topic_id FROM pages WHERE id=1").fetchone() == (123,)
        assert upgraded.execute("SELECT forum_topic_id FROM page_revisions WHERE id=11").fetchone() == (123,)
        assert upgraded.execute("SELECT version FROM page_ubuntu_releases").fetchall() == [("24.04",)]
        assert upgraded.execute("SELECT version FROM page_revision_ubuntu_releases").fetchall() == [("24.04",)]
        print("PASS: upgrade preserves pages, revisions, users, sessions, locks and metadata")

        must_reject(upgraded, "UPDATE pages SET forum_topic_id=0 WHERE id=1")
        must_reject(upgraded, "UPDATE pages SET forum_topic_id='abc' WHERE id=1")
        must_reject(upgraded, "INSERT INTO page_ubuntu_releases VALUES (1,'24.04')")
        must_reject(upgraded, "INSERT INTO page_ubuntu_releases VALUES (1,'99.99')")
        must_reject(upgraded, "INSERT INTO page_ubuntu_releases VALUES (999,'24.04')")
        must_reject(upgraded, "INSERT INTO page_revision_ubuntu_releases VALUES (999,'24.04')")
        must_reject(upgraded, "DELETE FROM ubuntu_releases WHERE version='24.04'")
        must_reject(upgraded, "UPDATE ubuntu_releases SET pro_support_ends_on='2099-01-01' WHERE version='26.10'")
        upgraded.execute("DELETE FROM page_ubuntu_releases WHERE page_id=1")
        assert upgraded.execute("SELECT version FROM page_revision_ubuntu_releases").fetchall() == [("24.04",)]
        upgraded.execute("DELETE FROM pages WHERE id=1")
        assert upgraded.execute("SELECT COUNT(*) FROM page_revisions").fetchone() == (0,)
        assert upgraded.execute("SELECT COUNT(*) FROM page_revision_ubuntu_releases").fetchone() == (0,)
        assert upgraded.execute("SELECT COUNT(*) FROM page_edit_locks").fetchone() == (0,)
        assert upgraded.execute("SELECT version FROM ubuntu_releases WHERE version='24.04'").fetchone() == ("24.04",)
        assert_integrity(upgraded)
        print("PASS: constraints, independent snapshots, cascades and database integrity")


if __name__ == "__main__":
    main()
