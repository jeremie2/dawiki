"""Fresh/upgrade, namespace constraints, stable redirect targets and lease guards."""
from pathlib import Path
import re

from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject, schema
from attachment_migrations import snapshot

PROJECT = Path(__file__).resolve().parents[1]
MIGRATIONS = sorted((PROJECT / "migrations").glob("*.sql"))
NAME = "20261219230000_add_page_rename_redirects.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1


def main():
    with database() as fresh, database() as db:
        apply(fresh, OLD + NEW)
        apply(db, OLD)
        legacy_fixture(db)
        db.execute("INSERT INTO users(id,nickname,email,role) VALUES(2,'staff','staff@example.invalid','staff')")
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(2,'Sub','Sub',''),(3,'Hardware/Video/Child','Child','')")
        db.execute("UPDATE pages SET html='<p>cache</p>',toc_html='',render_version=3,forum_topic_id=123 WHERE id=1")
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=2,trash_reason='Old' WHERE id=1")
        db.execute("INSERT INTO page_ubuntu_releases VALUES(1,'24.04')")
        db.execute("INSERT INTO page_revision_ubuntu_releases VALUES(10,'22.04'),(11,'24.04')")
        for revision, kind in [(3,'attachment'),(4,'trash'),(5,'restore'),(6,'trash')]:
            db.execute("INSERT INTO page_revisions(page_id,revision_number,title,markdown,revision_kind) VALUES(1,?,'Video','A',?)",(revision,kind))
        db.execute("INSERT INTO page_revision_ubuntu_releases SELECT id,'24.04' FROM page_revisions WHERE revision_number=6")
        db.execute("INSERT INTO attachments(id,owner_page_id,file_name) VALUES(7,1,'img.png')")
        db.execute("INSERT INTO attachment_references VALUES(1,7,'img.png'),(2,7,'img.png')")
        db.execute("""INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at,purge_pending)
                    VALUES(7,?,'image/png',90,CURRENT_TIMESTAMP,1)""",("b"*64,))
        db.commit()

        tables = [t for (t,) in db.execute("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")]
        before = snapshot(db,tables)
        dump = list(db.iterdump())
        db.executescript("BEGIN;\n"+NEW[0].read_text()+"\nROLLBACK;")
        assert list(db.iterdump()) == dump
        apply(db, NEW)
        assert before == snapshot(db,tables)
        assert schema(db) == schema(fresh)
        assert_integrity(db)
        assert_integrity(fresh)
        print("PASS: rollback, fresh/upgrade; lifecycle state, historical events, IDs, release snapshots, locks, attachments and reference index preserved")

        # Namespace works both ways, including direct SQLite writes.
        add = "INSERT INTO page_redirects(source_path,target_page_id,created_by) VALUES(?,?,2)"
        db.execute(add,("OldPath",1))
        rid = db.execute("SELECT id FROM page_redirects WHERE source_path='OldPath'").fetchone()[0]
        for source,target in [("OldPath",1),("Sub",1),("Hardware/Video",1),("static/x",1),("Documentazione",1),("ModificheRecenti",1),("~redirect",1),("Missing",999)]:
            must_reject(db,add,(source,target))
        must_reject(db,"INSERT INTO pages(path,title,markdown) VALUES('OldPath','X','')")
        must_reject(db,"UPDATE pages SET path='OldPath' WHERE id=2")
        must_reject(db,"UPDATE page_redirects SET source_path='Sub' WHERE id=?",(rid,))
        must_reject(db,"UPDATE page_redirects SET target_page_id=999 WHERE id=?",(rid,))
        db.execute(add,("OtherAlias",2))
        must_reject(db,"DELETE FROM pages WHERE id=2")
        must_reject(db,"UPDATE page_revisions SET revision_kind='unknown'")
        must_reject(db,"UPDATE page_revisions SET revision_kind=NULL")
        print("PASS: collision guards in both directions, reserved alias sources, FK restrict target deletion, revision constraints")

        # Simulate the atomic writes of the Rust rename route; SQL source of
        # resolution is the real application's join, not a separate algorithm.
        source = (PROJECT / "src/routes/redirects.rs").read_text()
        resolve = re.search(r'"(SELECT p.path FROM page_redirects r JOIN pages p ON p.id=r.target_page_id WHERE r.source_path=\?)"',source).group(1)
        def resolve_alias(path):
            return db.execute(resolve,(path,)).fetchone()
        assert resolve_alias("OldPath") == ("Hardware/Video",)
        db.execute("DELETE FROM page_edit_locks WHERE page_id=1")
        def move(old, new):
            db.execute("UPDATE pages SET path=?,title=?,updated_at=CURRENT_TIMESTAMP WHERE id=1",(new,new.split("/")[-1]))
            db.execute(add,(old,1))
            db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,revision_kind)
                        SELECT id,(SELECT MAX(revision_number)+1 FROM page_revisions WHERE page_id=1),title,markdown,'rename' FROM pages WHERE id=1""")
        move("Hardware/Video","Moved")
        move("Moved","Renamed/Unità")
        for path in ("OldPath","Hardware/Video","Moved"):
            assert resolve_alias(path)==("Renamed/Unità",)
        assert db.execute("SELECT id,path FROM pages WHERE id=3").fetchone()==(3,"Hardware/Video/Child")
        assert db.execute("SELECT id,owner_page_id FROM attachments").fetchone()==(7,1)
        assert db.execute("SELECT page_id,attachment_id,file_name FROM attachment_references ORDER BY page_id").fetchall()==[(1,7,"img.png"),(2,7,"img.png")]
        assert db.execute("SELECT is_protected,trashed_by,trash_reason,render_version,html FROM pages WHERE id=1").fetchone()==(1,2,"Old",3,"<p>cache</p>")

        # Current Rust permission SQL requires the latest schema. Historical
        # migration assertions above intentionally ran at their original boundary.
        apply(db, [p for p in MIGRATIONS if p.name > NAME])
        # Non-attachment revisions, including rename, invalidate an editor's old base revision.
        locks = (PROJECT / "src/edit_locks.rs").read_text()
        acquire = re.search(r'const ACQUIRE_SQL: &str = "(.*?)";',locks,re.S).group(1)
        def lease(base):
            return db.execute(acquire,("c"*64,base,"+300 seconds",2,1,base,base)).fetchone()
        assert lease(6) is None
        assert lease(7) is None
        assert lease(8)
        db.execute("DELETE FROM page_edit_locks WHERE page_id=1")
        db.execute("DELETE FROM page_redirects WHERE id=?",(rid,))
        db.execute(add,("OldPath",1))
        assert db.execute("SELECT id FROM page_redirects WHERE source_path='OldPath'").fetchone()[0] > rid
        assert db.execute("DELETE FROM page_redirects WHERE id=?",(rid,)).rowcount == 0
        db.execute("DELETE FROM users WHERE id=2")
        assert db.execute("SELECT DISTINCT created_by FROM page_redirects").fetchall()==[(None,)]
        assert_integrity(db)
        print("PASS: aliases resolve directly after repeated renames, subpages and media unchanged, stale leases and stale alias IDs rejected")


if __name__ == "__main__":
    main()
