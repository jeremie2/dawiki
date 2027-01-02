"""Fresh/upgrade and actual SQLite permission/lease guard checks."""
from pathlib import Path
import re
from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject, schema
from attachment_migrations import snapshot

PROJECT = Path(__file__).resolve().parents[1]
MIGRATIONS = sorted((PROJECT / "migrations").glob("*.sql"))
NAME = "20261219190000_add_page_lifecycle.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1


def main():
    with database() as fresh, database() as db:
        apply(fresh, OLD + NEW)
        apply(db, OLD)
        legacy_fixture(db)
        db.execute("INSERT INTO users(id,nickname,email,role) VALUES(2,'staff','staff@example.invalid','staff')")
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(2,'Other','Other','')")
        db.execute("UPDATE pages SET html='<p>cache</p>',toc_html='',render_version=3,forum_topic_id=123 WHERE id=1")
        db.execute("UPDATE page_revisions SET forum_topic_id=123 WHERE id=11")
        db.execute("INSERT INTO page_ubuntu_releases VALUES(1,'24.04')")
        db.execute("INSERT INTO page_revision_ubuntu_releases VALUES(10,'22.04'),(11,'24.04')")
        db.execute("INSERT INTO page_revisions(id,page_id,revision_number,title,markdown,revision_kind) VALUES(12,1,3,'Video','','attachment')")
        db.execute("INSERT INTO page_revision_ubuntu_releases VALUES(12,'24.04')")
        db.execute("""INSERT INTO attachments(id,owner_page_id,file_name,active_storage_key,
                    active_media_type,active_size_bytes,active_uploaded_at,active_uploaded_by)
                    VALUES(7,1,'img.png',?,'image/png',100,CURRENT_TIMESTAMP,1)""", ("a"*64,))
        db.execute("""INSERT INTO attachment_trash(id,attachment_id,storage_key,media_type,
                    size_bytes,uploaded_at,purge_pending)
                    VALUES(5,7,?,'image/png',90,CURRENT_TIMESTAMP,1)""", ("b"*64,))
        db.execute("INSERT INTO attachment_references VALUES(1,7,'img.png'),(2,7,'img.png')")
        db.commit()

        tables = [t for (t,) in db.execute(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")]
        old_columns = {t: [r[1] for r in db.execute(f"PRAGMA table_info({t})")] for t in tables}
        def original_snapshot():
            return {t: db.execute(f"SELECT {','.join(cols)} FROM {t} ORDER BY rowid").fetchall()
                    for t, cols in old_columns.items()}
        before = original_snapshot()
        apply(db, NEW)
        assert before == original_snapshot()
        assert schema(db) == schema(fresh)
        assert db.execute("SELECT id,trashed_at,trashed_by,trash_reason,write_restricted FROM pages ORDER BY id").fetchall() == [
            (1, None, None, None, 1), (2, None, None, None, 0)]
        assert_integrity(db)
        assert_integrity(fresh)
        print("PASS: fresh/upgrade; all old rows, revision IDs, release snapshots, leases, cache, shared references and pending blobs preserved")

        # FK, contradictory state, invalid revision kinds and original constraints.
        must_reject(db, "UPDATE pages SET trash_reason='bad' WHERE id=2")
        must_reject(db, "UPDATE pages SET trashed_by=2 WHERE id=2")
        must_reject(db, "UPDATE pages SET trashed_at='bad' WHERE id=2")
        must_reject(db, "UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=999 WHERE id=2")
        must_reject(db, "UPDATE page_revisions SET revision_kind='unknown'")
        must_reject(db, "UPDATE page_revisions SET revision_kind=NULL")
        must_reject(db, "UPDATE page_revisions SET forum_topic_id=-1")
        must_reject(db, "INSERT INTO page_revision_ubuntu_releases VALUES(999,'24.04')")
        must_reject(db, "INSERT INTO page_revisions(page_id,revision_number,title,markdown) VALUES(1,1,'dup','')")
        # Direct SQLite state changes are just fixtures for application SQL guards.
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=2,trash_reason='Obsoleta' WHERE id=2")
        must_reject(db, "UPDATE pages SET trashed_at=NULL WHERE id=2")
        must_reject(db, "UPDATE pages SET trash_reason='' WHERE id=2")
        assert db.execute("SELECT is_protected,write_restricted FROM pages WHERE id=2").fetchone() == (0,1)
        db.execute("UPDATE pages SET trashed_at=NULL,trashed_by=NULL,trash_reason=NULL WHERE id=2")
        assert db.execute("SELECT write_restricted FROM pages WHERE id=2").fetchone() == (0,)
        print("PASS: valid independent lifecycle state, FK, original revision and metadata constraints")

        # Current Rust permission SQL requires the latest schema. Historical
        # migration assertions above intentionally ran at their original boundary.
        apply(db, [p for p in MIGRATIONS if p.name > NAME])
        # Run the actual Rust SQL for lease acquisition, renewal, consumption,
        # and historical restore. Lifecycle events invalidate older editors.
        lock_source = (PROJECT / "src/edit_locks.rs").read_text()
        pages_source = (PROJECT / "src/routes/pages.rs").read_text()
        def guard(source, name):
            return re.search(r'const ' + name + r'_SQL: &str = "(.*?)";', source, re.S).group(1)
        acquire, renew, consume = (guard(lock_source, name) for name in ("ACQUIRE","RENEW","CONSUME"))
        restore = guard(pages_source, "RESTORE_GUARD")
        db.execute("INSERT INTO page_revisions(page_id,revision_number,title,markdown) VALUES(2,1,'Other','')")
        def lease(actor, base, char):
            return db.execute(acquire, (char*64,base,"+300 seconds",actor,2,base,base)).fetchone()
        assert lease(1,1,"c")
        db.execute("UPDATE page_edit_locks SET expires_at=datetime('now','-1 second') WHERE page_id=2")
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=2 WHERE id=2")
        db.execute("INSERT INTO page_revisions(page_id,revision_number,title,markdown,revision_kind) VALUES(2,2,'Other','','trash')")
        assert lease(1,2,"d") is None
        assert lease(2,1,"d") is None
        assert db.execute(restore, ("Other",2,1,2,1)).fetchone() is None
        assert lease(2,2,"d")
        assert db.execute(renew, ("+300 seconds",2,2,"d"*64)).fetchone()
        assert db.execute(consume, (2,2,"d"*64,2,"Other")).fetchone() == (2,)
        assert db.execute(restore, ("Other",2,2,2,1)).fetchone() == (2,)
        db.execute("UPDATE pages SET trashed_at=NULL,trashed_by=NULL,trash_reason=NULL WHERE id=2")
        db.execute("INSERT INTO page_revisions(page_id,revision_number,title,markdown,revision_kind) VALUES(2,3,'Other','','restore')")
        assert lease(1,1,"e") is None
        assert lease(2,2,"e") is None
        assert lease(1,3,"e")
        assert db.execute(consume, (2,1,"e"*64,3,"Other")).fetchone() == (2,)
        db.execute("UPDATE pages SET is_protected=1,trashed_at=CURRENT_TIMESTAMP,trashed_by=2 WHERE id=2")
        db.execute("UPDATE pages SET trashed_at=NULL,trashed_by=NULL,trash_reason=NULL WHERE id=2")
        assert lease(1,3,"f") is None
        assert lease(2,3,"f")
        db.execute("DELETE FROM page_edit_locks WHERE page_id=2")
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=2,trash_reason='Motivo' WHERE id=2")
        db.execute("DELETE FROM users WHERE id=2")
        assert db.execute("SELECT trashed_at IS NOT NULL,trashed_by,trash_reason FROM pages WHERE id=2").fetchone() == (1,None,"Motivo")
        assert_integrity(db)
        print("PASS: actual guards block normal users and stale editors; staff works; restore preserves protection; deleted author is safe")


if __name__ == "__main__":
    main()
