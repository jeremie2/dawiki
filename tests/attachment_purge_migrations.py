"""Regression checks for the pending-purge migration, using disposable SQLite."""
from pathlib import Path
from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject, schema

MIGRATIONS = sorted((Path(__file__).resolve().parents[1] / "migrations").glob("*.sql"))
NAME = "20261216190000_add_attachment_purge_pending.sql"
OLD = [path for path in MIGRATIONS if path.name < NAME]
NEW = [path for path in MIGRATIONS if path.name == NAME]
assert len(NEW) == 1

KEY_A, KEY_B, KEY_C = (c * 64 for c in "abc")


def original_snapshot(db, columns):
    return {table: db.execute(f"SELECT {','.join(fields)} FROM {table} ORDER BY rowid").fetchall()
            for table, fields in columns.items()}


def main():
    with database() as fresh, database() as upgraded:
        apply(fresh, OLD + NEW)
        apply(upgraded, OLD)
        legacy_fixture(upgraded)
        upgraded.execute("UPDATE pages SET html='',toc_html='',render_version=2 WHERE id=1")
        aid = upgraded.execute("""INSERT INTO attachments
            (owner_page_id,file_name,active_storage_key,active_media_type,active_size_bytes,active_uploaded_at,active_uploaded_by)
            VALUES(1,'image.png',?,'image/png',100,'2026-12-16',1)""", (KEY_A,)).lastrowid
        tid = upgraded.execute("""INSERT INTO attachment_trash
            (attachment_id,storage_key,media_type,size_bytes,uploaded_at,uploaded_by,trashed_by)
            VALUES(?,?,'image/png',91,'2026-12-15',1,1)""", (aid, KEY_B)).lastrowid
        upgraded.execute("INSERT INTO attachment_references VALUES(1,?,'image.png')", (aid,))
        upgraded.commit()
        columns = {t: [row[1] for row in upgraded.execute(f"PRAGMA table_info({t})")]
                   for t, in upgraded.execute("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")}
        before = original_snapshot(upgraded, columns)
        apply(upgraded, NEW)
        assert original_snapshot(upgraded, columns) == before
        assert upgraded.execute("SELECT purge_pending FROM attachment_trash").fetchall() == [(0,)]
        assert schema(upgraded) == schema(fresh)
        assert_integrity(fresh)
        assert_integrity(upgraded)
        print("PASS: new and upgraded databases, all old rows/metadata/references retained, recoverable by default")

        db = upgraded
        for invalid in (None, -1, 2, 0.5, "invalid"):
            must_reject(db, "UPDATE attachment_trash SET purge_pending=? WHERE id=?", (invalid, tid))
        db.execute("SAVEPOINT marker")
        db.execute("UPDATE attachment_trash SET purge_pending=1 WHERE id=?", (tid,))
        db.execute("ROLLBACK TO marker")
        db.execute("RELEASE marker")
        assert db.execute("SELECT purge_pending FROM attachment_trash WHERE id=?", (tid,)).fetchone() == (0,)
        db.execute("UPDATE attachment_trash SET purge_pending=1 WHERE id=?", (tid,))
        db.commit()
        for field, new in (("purge_pending", 0), ("storage_key", KEY_C), ("id", tid + 100)):
            must_reject(db, f"UPDATE attachment_trash SET {field}=? WHERE id=?", (new, tid))
        other = db.execute("INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'other.png')").lastrowid
        must_reject(db, "UPDATE attachment_trash SET attachment_id=? WHERE id=?", (other, tid))
        must_reject(db, """UPDATE attachments SET active_storage_key=?,active_media_type='image/png',
            active_size_bytes=91,active_uploaded_at='2026-12-16' WHERE id=?""", (KEY_B, other))
        assert db.execute("SELECT active_storage_key FROM attachments WHERE id=?", (aid,)).fetchone() == (KEY_A,)
        assert db.execute("SELECT storage_key,purge_pending FROM attachment_trash WHERE id=?", (tid,)).fetchone() == (KEY_B, 1)
        print("PASS: committed pending marker is irreversible and reserves the immutable storage key")
        db.execute("DELETE FROM attachment_trash WHERE id=? AND purge_pending=1", (tid,))
        assert db.execute("SELECT id,active_storage_key FROM attachments WHERE id=?", (aid,)).fetchone() == (aid, KEY_A)
        assert db.execute("SELECT attachment_id,file_name FROM attachment_references").fetchall() == [(aid, "image.png")]
        db.execute("""INSERT INTO attachment_trash (attachment_id,storage_key,media_type,size_bytes,uploaded_at)
            VALUES(?,?,'image/png',92,'2026-12-16')""", (aid, KEY_C))
        assert db.execute("SELECT purge_pending FROM attachment_trash").fetchall() == [(0,)]
        assert_integrity(db)
        print("PASS: completion deletes only the selected pending row, new trash remains recoverable")


if __name__ == "__main__":
    main()
