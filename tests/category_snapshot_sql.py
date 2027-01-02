"""Exercise the actual category/cache SQL from the Rust writer on disposable SQLite."""
import sqlite3

from attachment_archive_migrations import query
from category_migrations import MIGRATIONS, category
from metadata_migrations import apply, assert_integrity, database

CAT = "src/page_categories.rs"
STORE = "src/revision_store.rs"
CATALOG = query(CAT, "SELECT id, name, category_group FROM categories")
CURRENT = query(CAT, "SELECT c.id, c.name, c.category_group FROM page_categories pc")
HISTORY = query(CAT, "SELECT c.id, c.name, c.category_group FROM page_revision_categories pc")
CLEAR = query(CAT, "DELETE FROM page_categories WHERE page_id")
ASSIGN = query(CAT, "INSERT INTO page_categories (page_id, category_id)")
SNAPSHOT = query(CAT, "INSERT INTO page_revision_categories (revision_id, category_id)")
APPEND = query(STORE, "INSERT INTO page_revisions")
RELEASES = query("src/page_metadata.rs", "INSERT INTO page_revision_ubuntu_releases")
CACHE = query(STORE, "SELECT title, markdown,")
TOUCH = query(STORE, "UPDATE pages SET title = ?, updated_at")
from maintenance_policy_sql import query as constant
PREFLIGHT = constant("src/routes/editing.rs", "REUSE_CACHE_SQL")


def main():
    with database() as db:
        apply(db, MIGRATIONS)
        db.execute("INSERT INTO users(id,nickname,email,role) VALUES(1,'editor','editor@example.invalid','user')")
        db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(1,'session-1','2099-01-01 00:00:00')")
        db.execute("""INSERT INTO pages(id,path,title,markdown,html,toc_html,render_version)
                      VALUES(1,'Guide','Guide','Markdown','<p>Markdown</p>','',3),
                            (2,'Other','Other','Other','<p>Other</p>','',3)""")
        db.execute("INSERT INTO page_ubuntu_releases VALUES(1,'24.04')")
        db.execute("INSERT INTO attachment_references VALUES(1,99,'image.png')")
        hw, review = category(db, "Hardware"), category(db, "DaRevisionare")
        assert len(db.execute(CATALOG).fetchall()) == 29

        def set_ids(page, ids):
            db.execute(CLEAR, (page,))
            db.executemany(ASSIGN, [(page, cid) for cid in ids])

        def append(page, kind):
            rid = db.execute(APPEND, (1, "Test", kind, page)).fetchone()[0]
            db.execute(RELEASES, (rid, page))
            db.execute(SNAPSHOT, (rid, page))
            return rid

        def ids(sql, identity):
            return [r[0] for r in db.execute(sql, (identity,))]

        set_ids(1, [hw, review])
        first = append(1, "content")
        other = append(2, "content")
        assert ids(CURRENT, 1) == ids(HISTORY, first) == [hw, review]
        assert ids(HISTORY, other) == []
        db.commit()

        assert db.execute(PREFLIGHT, (1, "Markdown", 3, 1, "session-1")).fetchone() == (1,)
        assert db.execute(PREFLIGHT, (1, "Changed", 3, 1, "session-1")).fetchone() == (0,)
        assert db.execute(PREFLIGHT, (1, "Markdown", 2, 1, "session-1")).fetchone() == (0,)
        assert db.execute(CACHE, (3, 1)).fetchone() == ("Guide", "Markdown", 1)

        # Execute the metadata-only branch; prove no cache/reference columns were touched.
        db.execute("""CREATE TRIGGER forbid_cache BEFORE UPDATE OF html,toc_html,render_version ON pages
                      BEGIN SELECT RAISE(ABORT,'cache touched'); END""")
        db.execute("""CREATE TRIGGER forbid_refs BEFORE DELETE ON attachment_references
                      BEGIN SELECT RAISE(ABORT,'reference touched'); END""")
        db.execute(TOUCH, ("Guide", 1))
        set_ids(1, [review])
        second = append(1, "content")
        assert ids(CURRENT, 1) == ids(HISTORY, second) == [review]
        assert ids(HISTORY, first) == [hw, review]
        for kind in ("attachment", "rename", "trash", "restore"):
            assert ids(HISTORY, append(1, kind)) == [review]
        assert db.execute("SELECT html,toc_html,render_version FROM pages WHERE id=1").fetchone() == ("<p>Markdown</p>", "", 3)
        assert db.execute("SELECT * FROM attachment_references").fetchall() == [(1, 99, "image.png")]
        db.commit()
        print("PASS: actual SQL preserves cache/references and snapshots all revision kinds independently")

        db.execute("""CREATE TRIGGER fail_snapshot BEFORE INSERT ON page_revision_categories
                      BEGIN SELECT RAISE(ABORT,'snapshot failed'); END""")
        db.commit()
        before = db.execute("SELECT COUNT(*) FROM page_revisions").fetchone()
        db.execute("BEGIN")
        try:
            set_ids(1, [hw])
            append(1, "content")
        except sqlite3.IntegrityError:
            db.rollback()
        else:
            raise AssertionError("Expected failed snapshot")
        assert ids(CURRENT, 1) == [review]
        assert db.execute("SELECT COUNT(*) FROM page_revisions").fetchone() == before
        assert_integrity(db)
        print("PASS: failure during actual snapshot SQL rolls back associations and revision")


if __name__ == "__main__":
    main()
