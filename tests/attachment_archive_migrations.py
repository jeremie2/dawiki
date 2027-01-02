"""Upgrade, identity, provenance and reference inventory checks on disposable SQLite."""
from pathlib import Path
import re
from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject, schema

ROOT = Path(__file__).resolve().parents[1]
MIGRATIONS = sorted((ROOT / "migrations").glob("*.sql"))
NAME = "20261220010000_detach_attachments.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1


def snapshot(db, columns):
    return {t: db.execute(f"SELECT {','.join(fields)} FROM {t} ORDER BY rowid").fetchall()
            for t, fields in columns.items()}


def query(source, start):
    """Exercise the actual SQL strings used by Rust rather than a reimplementation."""
    match = re.search(r'"(' + re.escape(start) + r'[^"]+)"', (ROOT / source).read_text())
    assert match, start
    return match.group(1)


def main():
    with database() as fresh, database() as db:
        apply(fresh, OLD + NEW)
        apply(db, OLD)
        legacy_fixture(db)
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(2,'Other','Other',''),(3,'Third','Third','')")
        db.execute("UPDATE pages SET render_version=3,html='',toc_html=''")
        db.execute("""INSERT INTO attachments(id,owner_page_id,file_name,active_storage_key,active_media_type,active_size_bytes,active_uploaded_at,active_uploaded_by)
            VALUES(7,1,'same.png',?,'image/png',100,'2026-12-19',1),
                  (9,2,'same.png',?,'image/png',101,'2026-12-19',1)""", ("a"*64,"b"*64))
        db.execute("INSERT INTO attachments(id,owner_page_id,file_name) VALUES(8,1,'inactive.png'),(100,1,'gone.png')")
        db.execute("DELETE FROM attachments WHERE id=100")
        db.execute("""INSERT INTO attachment_trash(id,attachment_id,storage_key,media_type,size_bytes,uploaded_at,purge_pending)
            VALUES(5,7,?,'image/png',90,'2026-12-18',0),
                  (6,8,?,'image/png',91,'2026-12-18',1),
                  (90,8,?,'image/png',92,'2026-12-18',1)""", ("c"*64,"d"*64,"e"*64))
        db.execute("DELETE FROM attachment_trash WHERE id=90")
        db.executemany("INSERT INTO attachment_references VALUES(?,?,?)",
                       [(1,7,"same.png"),(2,7,"same.png"),(2,8,"inactive.png"),(2,9,"same.png"),
                        (2,7,"wrong.png"),(2,100,"gone.png"),(3,7,"same.png")])
        db.commit()
        columns = {t: [row[1] for row in db.execute(f"PRAGMA table_info({t})")]
                   for t, in db.execute("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")}
        before = snapshot(db, columns)
        seq = db.execute("SELECT name,seq FROM sqlite_sequence ORDER BY name").fetchall()
        db.executescript("BEGIN;\n" + NEW[0].read_text() + "\nROLLBACK;")
        assert snapshot(db, columns) == before
        assert db.execute("SELECT name,seq FROM sqlite_sequence ORDER BY name").fetchall() == seq
        apply(db, NEW)
        assert snapshot(db, columns) == before
        assert db.execute("SELECT name,seq FROM sqlite_sequence ORDER BY name").fetchall() == seq
        assert db.execute("SELECT detached_from_path,detached_at,detached_by FROM attachments").fetchall() == [(None,None,None)] * 3
        assert schema(db) == schema(fresh)
        assert_integrity(fresh)
        assert_integrity(db)
        print("PASS: fresh/upgrade/rollback, all original rows, references, pending markers and high-water marks retained")

        must_reject(db, "UPDATE attachments SET owner_page_id=NULL WHERE id=7")
        must_reject(db, "UPDATE attachments SET detached_at=CURRENT_TIMESTAMP WHERE id=7")
        must_reject(db, "UPDATE attachments SET owner_page_id=NULL,detached_from_path='',detached_at=CURRENT_TIMESTAMP WHERE id=7")
        must_reject(db, "UPDATE attachments SET owner_page_id=NULL,detached_from_path='Old',detached_at='invalid' WHERE id=7")
        must_reject(db, "DELETE FROM pages WHERE id=1")
        must_reject(db, "INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'same.png')")
        new_id = db.execute("INSERT INTO attachments(owner_page_id,file_name) VALUES(3,'new.png')").lastrowid
        assert new_id > 100
        new_trash = db.execute("""INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at)
            VALUES(8,?,'image/png',100,'2026-12-18')""", ("f"*64,)).lastrowid
        assert new_trash > 90
        db.execute("UPDATE attachments SET owner_page_id=NULL,detached_from_path='Old/One',detached_at=CURRENT_TIMESTAMP,detached_by=1 WHERE id IN (7,8)")
        db.execute("UPDATE attachments SET owner_page_id=NULL,detached_from_path='Old/Two',detached_at=CURRENT_TIMESTAMP,detached_by=1 WHERE id=9")
        assert db.execute("SELECT id,file_name,active_storage_key FROM attachments WHERE owner_page_id IS NULL ORDER BY id").fetchall() == [(7,'same.png','a'*64),(8,'inactive.png',None),(9,'same.png','b'*64)]
        must_reject(db,"UPDATE attachments SET file_name='new.png' WHERE id=7")
        must_reject(db,"UPDATE attachments SET id=77 WHERE id=7")
        must_reject(db,"DELETE FROM attachments WHERE id=7")
        must_reject(db,"UPDATE attachment_trash SET purge_pending=0 WHERE id=6")
        must_reject(db,"UPDATE attachment_trash SET attachment_id=9 WHERE id=6")
        must_reject(db,"UPDATE attachment_trash SET storage_key=? WHERE id=6",("b"*64,))
        must_reject(db,"UPDATE attachments SET active_storage_key=? WHERE id=7",("d"*64,))
        print("PASS: nullable ownership requires provenance, same-name detached identities allowed, immutable URLs and original safety triggers retained")

        refs = query("src/attachments.rs", "SELECT r.attachment_id,r.file_name,a.id AS matched_id")
        usage = query("src/attachments.rs", "SELECT a.id,p.id,p.path FROM attachments a")
        db.execute("UPDATE attachments SET owner_page_id=3,detached_from_path=NULL,detached_at=NULL,detached_by=NULL WHERE id=9")
        rows = {r[:2]: r[2:] for r in db.execute(refs,(2,3))}
        assert rows[(7,"same.png")] == (7,None,None,"Old/One",1)
        assert rows[(8,"inactive.png")] == (8,None,None,"Old/One",0)
        assert rows[(9,"same.png")] == (9,3,"Third",None,1)
        assert rows[(7,"wrong.png")] == (None,None,None,None,0)
        assert rows[(100,"gone.png")] == (None,None,None,None,0)
        db.execute("UPDATE pages SET path='Renamed' WHERE id=3")
        assert any(r[4]=="Renamed" for r in db.execute(refs,(2,3)))
        db.execute("UPDATE pages SET render_version=2 WHERE id=3")
        assert list(db.execute(usage,(3,))) == [(7,1,"Hardware/Video"),(7,2,"Other"),(8,2,"Other")]
        db.execute("UPDATE pages SET render_version=NULL,html=NULL,toc_html=NULL WHERE id=2")
        assert not list(db.execute(refs,(2,3)))
        assert list(db.execute(usage,(3,))) == [(7,1,"Hardware/Video")]
        print("PASS: actual Rust inventory SQL matches ID and name, resolves renames, includes inactive identities and rejects stale cache")
        # Current Rust permission SQL requires the latest schema. Historical
        # migration assertions above intentionally ran at their original boundary.
        apply(db, [p for p in MIGRATIONS if p.name > NAME])
        preview = query("src/routes/media.rs","SELECT a.file_name,t.storage_key,t.media_type,t.size_bytes")
        db.execute("INSERT INTO users(id,nickname,email,role) VALUES(2,'staff','staff@example.invalid','staff')")
        assert list(db.execute(preview,(1,5))) == []
        assert list(db.execute(preview,(2,5))) == [("same.png","c"*64,"image/png",90)]
        assert list(db.execute(preview,(2,6))) == []
        print("PASS: detached trash preview staff-only; pending purge never previewable")
        # Simulate the future lifecycle step only in the test fixture.
        db.execute("DELETE FROM pages WHERE id=1")
        assert db.execute("SELECT active_storage_key FROM attachments WHERE id=7").fetchone() == ("a"*64,)
        assert_integrity(db)
        print("PASS: deleting former owner preserves detached file and references")

if __name__ == "__main__":
    main()
