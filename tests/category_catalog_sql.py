"""Regression checks against the actual public catalog and management SQL."""
from attachment_archive_migrations import query
from category_migrations import MIGRATIONS, category
from metadata_migrations import apply, assert_integrity, database, must_reject

USAGE = query("src/page_categories.rs", "SELECT c.id, c.name, c.category_group,")
PAGES = query("src/page_categories.rs", "SELECT p.path, p.title FROM page_categories")
SESSION = query("src/routes/auth.rs", "SELECT EXISTS(SELECT 1 FROM users u JOIN user_sessions")
CREATE = query("src/routes/categories.rs", "INSERT INTO categories(name,category_group)")
RENAME = query("src/routes/categories.rs", "UPDATE categories SET name=?,category_group=?")
DELETE = query("src/routes/categories.rs", "DELETE FROM categories WHERE id")


def usage(db, cid=None, management=False):
    return db.execute(USAGE, (management, management, cid, cid)).fetchall()


def main():
    with database() as db:
        apply(db, MIGRATIONS)
        db.execute("""INSERT INTO users(id,nickname,email,role) VALUES
            (1,'editor','editor@example.invalid','user'),
            (2,'staff','staff@example.invalid','staff'),
            (3,'admin','admin@example.invalid','admin')""")
        db.execute("""INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES
            (1,'user-token','2099-01-01 00:00:00'),
            (2,'staff-token','2099-01-01 00:00:00'),
            (3,'admin-token','2099-01-01 00:00:00')""")
        db.execute("""INSERT INTO pages(id,path,title,markdown,is_protected,html,toc_html,render_version)
            VALUES(1,'Guide/Video','Video','A',0,'<p>A</p>','',3),
                  (2,'Guide/Audio','Titolo personalizzato','B',1,'<p>B</p>','',3),
                  (3,'Guide/Trash','Trash','C',0,NULL,NULL,NULL),
                  (4,'Guide/Old','Old','D',0,NULL,NULL,NULL)""")
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP WHERE id=3")
        db.execute("""INSERT INTO page_revisions(id,page_id,revision_number,title,markdown)
                      SELECT id,id,1,title,markdown FROM pages""")
        db.execute("INSERT INTO page_redirects(source_path,target_page_id) VALUES('Guide/Alias',1)")
        hw = category(db, "Hardware")
        db.executemany("INSERT INTO page_categories VALUES(?,?)", [(1, hw), (2, hw), (3, hw)])
        db.executemany("INSERT INTO page_revision_categories VALUES(?,?)", [(i, hw) for i in range(1, 5)])
        db.commit()

        public = usage(db, hw)
        management = usage(db, hw, True)
        assert public == [(hw, "Hardware", "guide", 2, 0, 0)]
        assert management == [(hw, "Hardware", "guide", 2, 3, 4)]
        assert len(usage(db)) == 29
        assert db.execute(PAGES, (hw,)).fetchall() == [
            ("Guide/Audio", "Titolo personalizzato"), ("Guide/Video", "Video")
        ]
        assert usage(db, 9999) == []
        assert db.execute(PAGES, (category(db, "WikiDoc"),)).fetchall() == []
        print("PASS: public list/count exclude trash, historical-only memberships and aliases; protected pages remain visible")

        # Verify the actual privileged-session predicate in the write transaction.
        for actor, token, result in [(1, "user-token", 0), (2, "staff-token", 1),
                                     (3, "admin-token", 1), (2, "admin-token", 0),
                                     (99, "staff-token", 0), (3, "invalid", 0)]:
            assert db.execute(SESSION, (actor, token)).fetchone() == (result,)
        db.execute("UPDATE users SET role='user' WHERE id=2")
        assert db.execute(SESSION, (2, "staff-token")).fetchone() == (0,)
        db.execute("UPDATE user_sessions SET expires_at='2000-01-01 00:00:00' WHERE user_id=3")
        assert db.execute(SESSION, (3, "admin-token")).fetchone() == (0,)
        print("PASS: SQL rechecks current staff/admin role and session identity/expiry")

        tables = ("pages", "page_revisions", "page_categories", "page_revision_categories")
        before = {t: db.execute(f"SELECT * FROM {t} ORDER BY rowid").fetchall() for t in tables}
        db.execute(RENAME, ("Unità video", "servizio", hw))
        assert usage(db, hw, True) == [(hw, "Unità video", "servizio", 2, 3, 4)]
        assert before == {t: db.execute(f"SELECT * FROM {t} ORDER BY rowid").fetchall() for t in tables}
        must_reject(db, DELETE, (hw,))
        db.execute("DELETE FROM page_categories WHERE category_id=?", (hw,))
        assert usage(db, hw, True) == [(hw, "Unità video", "servizio", 0, 0, 4)]
        must_reject(db, DELETE, (hw,))
        new = db.execute(CREATE, ("Temporanea", "comunita")).lastrowid
        must_reject(db, CREATE, ("temporanea", "guide"))
        db.execute(DELETE, (new,))
        newer = db.execute(CREATE, ("Temporanea", "guide")).lastrowid
        assert newer > new
        assert usage(db, new, True) == []
        db.commit()
        assert_integrity(db)
        print("PASS: actual catalog writes preserve historical identity and cache; FK protects referenced categories and IDs are not reused")


if __name__ == "__main__":
    main()
