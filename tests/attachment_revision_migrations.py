"""Check the attachment-history migration and the actual SQLite lease guards."""
from pathlib import Path
import re

from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject, schema
from attachment_migrations import snapshot

PROJECT = Path(__file__).resolve().parents[1]
MIGRATIONS = sorted((PROJECT / "migrations").glob("*.sql"))
NAME = "20261215220000_add_revision_kind.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1

# Test the SQL actually embedded in the Rust implementation, not a separately
# maintained imitation. Rust/HTTP tests cover its integration and bind order.
SOURCE = (PROJECT / "src/edit_locks.rs").read_text()


def guard(name):
    match = re.search(r'const ' + name + r'_SQL: &str = "(.*?)";', SOURCE, re.S)
    assert match, name
    return match.group(1)


def main():
    with database() as fresh, database() as db:
        apply(fresh, OLD + NEW)
        apply(db, OLD)
        legacy_fixture(db)
        db.execute("INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'old.png')")
        db.commit()
        tables = [t for (t,) in db.execute(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")]
        before = snapshot(db, tables)
        apply(db, NEW)
        after = snapshot(db, tables)
        assert after["page_revisions"] == [r + ("content",) for r in before["page_revisions"]]
        assert all(after[t] == before[t] for t in tables if t != "page_revisions")
        assert schema(db) == schema(fresh)
        must_reject(db, "UPDATE page_revisions SET revision_kind='unknown'")
        must_reject(db, "UPDATE page_revisions SET revision_kind=NULL")
        assert_integrity(db)
        print("PASS: migration preserves existing revisions, attachments and all other data")

        # The SQL guards are from the current application, not the historical migration.
        apply(db, [p for p in MIGRATIONS if p.name > NAME])

        # A separate page with a known base revision and no existing lease.
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(99,'LeaseTest','Test','A')")
        db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown)
                      VALUES(99,1,'Test','A')""")
        db.execute("UPDATE pages SET is_protected=0 WHERE id=99")
        actor = db.execute("SELECT id FROM users WHERE role IN ('user','staff','admin') LIMIT 1").fetchone()[0]
        token = 'b' * 64
        attempt = 0
        acquire = guard("ACQUIRE")
        renew = guard("RENEW")
        consume = guard("CONSUME")

        def lease(base):
            nonlocal token, attempt
            attempt += 1
            candidate = f"{attempt:064x}"
            result = db.execute(acquire, (candidate, base, "+300 seconds", actor, 99, base, base)).fetchone()
            if result:
                token = candidate
            return result

        def extend():
            return db.execute(renew, ("+300 seconds", 99, actor, token)).fetchone()

        def save(base):
            return db.execute(consume, (99, actor, token, base, "LeaseTest")).fetchone()

        assert lease(2) is None
        assert lease(1)
        db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,revision_kind)
                      VALUES(99,2,'Test','A','attachment')""")
        assert extend()
        assert lease(2) is None   # no competing acquisition
        assert save(1) == (99,)
        assert lease(1)          # an editor opened before the upload can still acquire
        db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown)
                      VALUES(99,3,'Test','B')""")
        assert extend() is None
        assert save(1) is None
        db.execute("DELETE FROM page_edit_locks WHERE page_id=99")
        assert lease(1) is None
        assert lease(2) is None
        assert lease(3)
        assert save(3) == (99,)
        db.commit()
        assert_integrity(db)
        print("PASS: actual lease SQL accepts attachment-only changes and rejects stale content")


if __name__ == "__main__":
    main()
