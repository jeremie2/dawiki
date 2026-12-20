"""SQL-level regression checks for the final lifecycle migration and transitions."""
from pathlib import Path
from attachment_archive_migrations import query, snapshot
from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject, schema

ROOT = Path(__file__).resolve().parents[1]
MIGRATIONS = sorted((ROOT / "migrations").glob("*.sql"))
NAME = "20261220020000_retire_page_ids.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1

CLEAR = query("src/routes/page_delete.rs", "UPDATE attachments SET active_storage_key=NULL")
DISCARD = query("src/attachment_publication.rs", "INSERT INTO attachment_trash")
DETACH = query("src/routes/page_delete.rs", "UPDATE attachments SET owner_page_id=NULL")
DROP_ALIASES = query("src/routes/page_delete.rs", "DELETE FROM page_redirects WHERE target_page_id=")
DROP_PAGE = query("src/routes/page_delete.rs", "DELETE FROM pages WHERE id=? AND path=")
ALLOCATE = query("src/routes/pages.rs", "INSERT INTO pages (id, path, title, markdown, html, toc_html, render_version)")
REFS = query("src/attachments.rs", "SELECT p.id, p.path FROM attachment_references r")


def transition(db):
    """Run the same metadata SQL as the deletion handler in a transaction."""
    for aid, key, mime, size, date, author, name in db.execute(
        """SELECT id,active_storage_key,active_media_type,active_size_bytes,
           active_uploaded_at,active_uploaded_by,file_name FROM attachments WHERE owner_page_id=100 ORDER BY id"""
    ).fetchall():
        others = [row for row in db.execute(REFS,(aid,name)) if row[0] != 100]
        if not others and key:
            db.execute(CLEAR,(aid,))
            db.execute(DISCARD,(aid,key,mime,size,date,author,1))
        db.execute(DETACH,("Owner",1,aid,100))
    db.execute(DROP_ALIASES,(100,))
    db.execute(DROP_PAGE,(100,"Owner"))


def main():
    with database() as fresh, database() as db:
        apply(fresh, OLD + NEW)
        apply(db, OLD)
        legacy_fixture(db)
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(100,'Owner','Owner',''),(2,'Owner/Child','Child',''),(3,'Consumer','Consumer','')")
        db.execute("UPDATE pages SET render_version=3,html='',toc_html=''")
        db.execute("""INSERT INTO page_revisions(id,page_id,revision_number,title,markdown,author_id)
                      VALUES(100,100,1,'Owner','',1)""")
        db.execute("INSERT INTO page_ubuntu_releases(page_id,version) VALUES(100,'24.04')")
        db.execute("INSERT INTO page_revision_ubuntu_releases VALUES(100,'24.04')")
        db.execute("INSERT INTO page_redirects(source_path,target_page_id) VALUES('OldOwner',100),('Unrelated',3)")
        db.execute("""INSERT INTO attachments(id,owner_page_id,file_name,active_storage_key,
                      active_media_type,active_size_bytes,active_uploaded_at,active_uploaded_by) VALUES
                      (10,100,'shared.png',?,'image/png',100,'2026-12-19',1),
                      (11,100,'own.png',?,'image/png',101,'2026-12-19',1),
                      (12,3,'foreign.png',?,'image/png',102,'2026-12-19',1)""",("a"*64,"b"*64,"c"*64))
        db.execute("INSERT INTO attachments(id,owner_page_id,file_name) VALUES(13,100,'inactive.png')")
        db.execute("""INSERT INTO attachment_trash(id,attachment_id,storage_key,media_type,size_bytes,uploaded_at,purge_pending)
                      VALUES(20,10,?,'image/png',90,'2026-12-18',0),
                            (21,13,?,'image/png',91,'2026-12-18',1)""",("d"*64,"e"*64))
        db.executemany("INSERT INTO attachment_references VALUES(?,?,?)",
                       [(100,10,"shared.png"),(100,11,"own.png"),(100,12,"foreign.png"),
                        (3,10,"shared.png"),(3,11,"wrong.png"),(2,13,"inactive.png")])
        db.commit()
        cols = {t: [row[1] for row in db.execute(f"PRAGMA table_info({t})")]
                for t, in db.execute("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")}
        before = snapshot(db,cols)
        apply(db,NEW)
        assert snapshot(db,cols) == before
        assert schema(db) == schema(fresh)
        assert_integrity(db)
        assert_integrity(fresh)
        print("PASS: new and upgraded databases, migration preserves all prior data")

        # Abort after all file/alias changes but before DELETE; rollback must
        # restore active files and preserve every owned row and redirect.
        db.execute("""CREATE TRIGGER test_fail_delete BEFORE DELETE ON pages WHEN OLD.id=100
                   BEGIN SELECT RAISE(ABORT,'simulated failure'); END""")
        db.commit()
        db.execute("BEGIN")
        try:
            transition(db)
        except Exception as error:
            assert "simulated failure" in str(error), error
            db.rollback()
        else:
            raise AssertionError("Delete should have failed")
        assert snapshot(db,cols) == before
        assert not db.execute("SELECT * FROM retired_page_ids").fetchall()
        db.execute("DROP TRIGGER test_fail_delete")
        db.commit()
        db.execute("BEGIN IMMEDIATE")
        transition(db)
        db.commit()
        assert db.execute("SELECT id,path FROM pages ORDER BY id").fetchall() == [(1,"Hardware/Video"),(2,"Owner/Child"),(3,"Consumer")]
        assert db.execute("SELECT id FROM retired_page_ids").fetchall() == [(100,)]
        assert db.execute("SELECT source_path,target_page_id FROM page_redirects").fetchall() == [("Unrelated",3)]
        assert not db.execute("SELECT * FROM page_revisions WHERE page_id=100").fetchall()
        assert not db.execute("SELECT * FROM page_ubuntu_releases WHERE page_id=100").fetchall()
        assert not db.execute("SELECT * FROM page_revision_ubuntu_releases WHERE revision_id=100").fetchall()
        assert db.execute("SELECT id,owner_page_id,active_storage_key FROM attachments ORDER BY id").fetchall() == [
            (10,None,"a"*64),(11,None,None),(12,3,"c"*64),(13,None,None)]
        assert db.execute("SELECT attachment_id,storage_key,purge_pending FROM attachment_trash ORDER BY id").fetchall() == [
            (10,"d"*64,0),(13,"e"*64,1),(11,"b"*64,0)]
        assert db.execute("SELECT * FROM attachment_references ORDER BY page_id,attachment_id").fetchall() == [
            (2,13,"inactive.png"),(3,10,"shared.png"),(3,11,"wrong.png")]
        assert_integrity(db)
        print("PASS: atomic rollback and deletion, shared key intact, unused image trashed, pending version preserved, unrelated ownership and children intact")

        # Verify the actual archive mutation lookup SQL is segregated from
        # page ownership, including its private pending-purge lookup.
        owned_scope = query("src/attachment_trash.rs", "SELECT * FROM attachments WHERE id=? AND owner_page_id IS")
        trash_scope = query("src/attachment_trash.rs", "SELECT a.* FROM attachments a JOIN attachment_trash")
        pending_scope = query("src/attachment_trash.rs", "SELECT t.storage_key FROM attachment_trash t JOIN attachments")
        replacement_scope = query("src/attachment_publication.rs", "SELECT * FROM attachments WHERE id=? AND owner_page_id IS")
        assert db.execute(owned_scope,(10,None)).fetchone()[0] == 10
        assert db.execute(owned_scope,(10,100)).fetchone() is None
        assert db.execute(owned_scope,(12,None)).fetchone() is None
        assert db.execute(owned_scope,(12,3)).fetchone()[0] == 12
        assert db.execute(trash_scope,(20,None)).fetchone()[0] == 10
        assert db.execute(trash_scope,(20,3)).fetchone() is None
        assert db.execute(pending_scope,(21,None)).fetchone() == ("e"*64,)
        assert db.execute(pending_scope,(21,100)).fetchone() is None
        assert db.execute(replacement_scope,(10,)).fetchone()[0] == 10
        assert db.execute(replacement_scope,(12,)).fetchone() is None
        print("PASS: actual archive write and purge lookup SQL separates detached and page-owned identities")

        must_reject(db,"INSERT INTO pages(id,path,title,markdown) VALUES(100,'Reuse','Reuse','')")
        must_reject(db,"UPDATE pages SET id=100 WHERE id=2")
        new_id = db.execute(ALLOCATE,("Owner","Owner","","","",3)).lastrowid
        assert new_id > 100
        assert db.execute("SELECT owner_page_id,detached_from_path FROM attachments WHERE id=10").fetchone() == (None,"Owner")
        # Even deleting the highest newly allocated row cannot make its ID reusable.
        db.execute("DELETE FROM pages WHERE id=?",(new_id,))
        assert db.execute(ALLOCATE,("Owner","Owner","","","",3)).lastrowid > new_id
        assert_integrity(db)
        print("PASS: retired page IDs cannot be reused, even after recreating the same path")


if __name__ == "__main__":
    main()
