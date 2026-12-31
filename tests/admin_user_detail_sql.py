"""Account summaries and per-author history using the actual Rust SQL."""
from admin_activity_sql import constant, directory, MIGRATIONS
from metadata_migrations import apply, assert_integrity, database

ACCOUNT = constant("ACCOUNT_SQL")
ACTIVITY = constant("ACTIVITY_SQL")


def history(db, uid, offset=0):
    return db.execute(ACTIVITY, (uid, 50, offset)).fetchall()


def main():
    with database() as db:
        apply(db, MIGRATIONS)
        db.execute("""INSERT INTO users(id,nickname,email,role,password_hash,last_login_at)
            VALUES(1,'editor','editor@example.invalid','user','secret-hash','2026-12-29 12:00:00'),
                  (2,'staff','staff@example.invalid','staff',NULL,NULL),
                  (3,'inactive','inactive@example.invalid','user',NULL,NULL)""")
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(1,'Old','Old','text')")
        # First revision by another author; equal timestamps force the ID tie-breaker.
        kinds = ["content", "content", "attachment", "trash", "restore", "rename"]
        for n, kind in enumerate(kinds, 1):
            db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id,
                revision_kind,created_at,comment) VALUES(1,?,'Old','text',?,?,'2026-12-29 12:01:00',?)""",
                       (n, 2 if n == 1 else 1, kind, f"Comment {n}"))
        db.execute("UPDATE pages SET path='Guide/Unità' WHERE id=1")
        db.execute("""INSERT INTO page_redirects(source_path,target_page_id) VALUES('Old',1)""")
        db.commit()

        account = db.execute(ACCOUNT, (1,)).fetchone()
        assert account[:4] == (1, "editor", "editor@example.invalid", "user")
        assert account[5:] == ("2026-12-29 12:00:00", 5, "2026-12-29 12:01:00")
        assert "secret-hash" not in account
        assert account[6:8] == directory(db, "editor")[0][4:6]
        assert db.execute(ACCOUNT, (999,)).fetchone() is None
        inactive = db.execute(ACCOUNT, (3,)).fetchone()
        assert inactive[5:] == (None, 0, None) and not history(db, 3)

        events = history(db, 1)
        assert [event[1] for event in events] == [6, 5, 4, 3, 2]
        assert all(event[0] == "Guide/Unità" for event in events)
        assert [event[4] for event in events] == kinds[:0:-1]
        assert [event[5] for event in events] == [5, 4, 3, 2, 1]
        assert history(db, 2)[0][5] is None
        assert len(history(db, 2)) == 1
        print("PASS: account/list consistency, private fields, inactive users, revision kinds, canonical paths, previous revision by another author")

        db.executemany("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id,created_at)
            VALUES(1,?,'Old','text',1,'2026-12-29 12:01:00')""", [(n,) for n in range(7, 57)])
        first, second = history(db, 1), history(db, 1, 50)
        assert len(first) == 50 and len(second) == 5
        assert [row[1] for row in first + second] == list(range(56, 1, -1))
        assert not history(db, 1, 100)
        db.execute("DELETE FROM page_redirects WHERE target_page_id=1")
        db.execute("DELETE FROM pages WHERE id=1")
        assert not history(db, 1)
        assert db.execute(ACCOUNT, (1,)).fetchone()[6:] == (0, None)
        db.commit()
        assert_integrity(db)
        print("PASS: deterministic pagination with tied timestamps and deleted-page cascade")


if __name__ == "__main__":
    main()
