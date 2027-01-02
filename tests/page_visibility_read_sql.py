"""Actual Rust read queries: hidden content, public projections and session snapshots."""
from pathlib import Path
import sqlite3
import tempfile
from contextlib import closing

from admin_activity_sql import MIGRATIONS
from maintenance_policy_sql import query
from metadata_migrations import apply, assert_integrity, database

PAGES = "src/routes/pages.rs"
ACCESS = query(PAGES, "PAGE_ACCESS_SQL")
SOURCE = query(PAGES, "PAGE_SOURCE_SQL")
CONTENT = query(PAGES, "PAGE_CONTENT_SQL")
REVISION = query(PAGES, "REVISION_CONTENT_SQL")
DIFF = query(PAGES, "DIFF_CONTENT_SQL")
HISTORY = query(PAGES, "HISTORY_SQL")
RECENT = query(PAGES, "RECENT_CHANGES_SQL")
COMMENTS = query("src/revision_store.rs", "RECENT_COMMENTS_SQL")
TRASH = query("src/routes/page_lifecycle.rs", "TRASH_LIST_SQL")
OWNER = query("src/routes/page_attachments.rs", "OWNER_SQL")
IDENTITY = query("src/routes/auth.rs", "CURRENT_USER_SQL")
PREFLIGHT = query("src/routes/editing.rs", "REUSE_CACHE_SQL")


def seed(db):
    db.execute("""INSERT INTO users(id,nickname,email,role,is_trusted) VALUES
        (1,'ordinary','ordinary@example.invalid','user',1),
        (2,'staff','staff@example.invalid','staff',0),
        (3,'admin','admin@example.invalid','admin',0)""")
    for actor in (1, 2, 3):
        db.execute("""INSERT INTO user_sessions(user_id,token_hash,expires_at)
            VALUES(?,?,'2099-01-01 00:00:00')""", (actor, f"session-{actor}"))
    db.execute("""INSERT INTO pages(id,path,title,markdown,html,toc_html,render_version,is_hidden)
        VALUES(1,'News','Newsletter','SECRET-MD','SECRET-HTML','SECRET-TOC',3,1),
              (2,'News/Child','Child','PUBLIC-MD','PUBLIC-HTML','PUBLIC-TOC',3,0)""")
    db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id,comment)
        VALUES(1,1,'OLD-SECRET-TITLE','SECRET-OLD',1,'SECRET-COMMENT-USER'),
              (1,2,'Newsletter','SECRET-MD',2,'SECRET-COMMENT-STAFF'),
              (2,1,'Child','PUBLIC-MD',1,'PUBLIC-COMMENT')""")
    db.execute("""UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=2,
        trash_reason='SECRET-TRASH-REASON' WHERE id=1""")
    db.commit()


def permitted(db, token):
    row = db.execute(IDENTITY, (token,)).fetchone()
    return row is not None and row[2] in ("staff", "admin")


def test_queries():
    with database() as db:
        apply(db, MIGRATIONS)
        seed(db)
        for token in (None, "session-1", "invalid", "session-2", "session-3"):
            privilege = permitted(db, token)
            assert privilege == (token in ("session-2", "session-3"))
            header = db.execute(ACCESS, ("News", privilege)).fetchone()
            assert header[:5] == (1, "Newsletter", 1, 0, 1)
            assert header[-1] == ("SECRET-TRASH-REASON" if privilege else None)
            assert db.execute(OWNER, ("News", privilege)).fetchone()[-1] == header[-1]
            assert db.execute(SOURCE, (1, privilege)).fetchone() == (
                ("SECRET-MD", None, None) if privilege else None)
            assert db.execute(CONTENT, (3, 1, privilege)).fetchone() == (
                (None, "SECRET-HTML", "SECRET-TOC") if privilege else None)
            assert db.execute(CONTENT, (4, 1, privilege)).fetchone() == (
                ("SECRET-MD", None, None) if privilege else None)
            rows = db.execute(REVISION, ("News", 1, privilege)).fetchall()
            assert bool(rows) == privilege
            if privilege:
                assert rows[0][1:3] == ("OLD-SECRET-TITLE", "SECRET-OLD")
            rows = db.execute(DIFF, ("News", 1, 2, privilege)).fetchall()
            assert len(rows) == (2 if privilege else 0)
            rows = db.execute(HISTORY, (1, privilege)).fetchall()
            assert [r[0] for r in rows] == [2, 1]
            assert [r[3] for r in rows] == (
                ["SECRET-COMMENT-STAFF", "SECRET-COMMENT-USER"] if privilege else [None,None])
            recent = db.execute(RECENT, (privilege,)).fetchall()
            assert len(recent) == 3
            hidden_rows = [r for r in recent if r[0] == "News"]
            assert all(r[-1] == int(not privilege) for r in hidden_rows)
            assert all((r[4] is not None) == privilege for r in hidden_rows)
            assert next(r for r in recent if r[0] == "News/Child")[4] == "PUBLIC-COMMENT"
            assert db.execute(TRASH, (privilege,)).fetchone()[-1] == header[-1]
            assert db.execute(SOURCE, (2, privilege)).fetchone() == ("PUBLIC-MD",None,None)
        assert db.execute(PREFLIGHT,(1,"SECRET-MD",3,1,"session-1")).fetchone() == (0,)
        assert db.execute(PREFLIGHT,(1,"SECRET-MD",3,2,"session-2")).fetchone() == (1,)
        assert db.execute(PREFLIGHT,(1,"SECRET-MD",3,2,"session-1")).fetchone() == (0,)
        assert db.execute(COMMENTS,(1,)).fetchall() == [("PUBLIC-COMMENT",)]
        assert db.execute(COMMENTS,(2,)).fetchall() == [("SECRET-COMMENT-STAFF",)]
        db.execute("UPDATE wiki_moderation_settings SET emergency_level=3")
        assert db.execute(IDENTITY,("session-2",)).fetchone()[-1] == 0
        assert permitted(db,"session-2")
        db.execute("UPDATE users SET role='user' WHERE id=2")
        assert not permitted(db,"session-2")
        assert db.execute(COMMENTS,(2,)).fetchall() == []
        db.execute("UPDATE users SET role='staff' WHERE id=2")
        db.execute("DELETE FROM user_sessions WHERE user_id=2")
        assert not permitted(db,"session-2")
        db.execute("UPDATE pages SET is_hidden=0 WHERE id=1")
        assert db.execute(SOURCE,(1,False)).fetchone() == ("SECRET-MD",None,None)
        assert db.execute(HISTORY,(1,False)).fetchall()[1][3] == "SECRET-COMMENT-USER"
        db.commit()
        assert_integrity(db)
    print("PASS: public identity and metadata, guarded cache/source/revisions/diff, comment and reason redaction, role/session/emergency matrix")


def snapshot_test():
    # Readers use the same consistent SQLite snapshot for the exact session
    # and page state. A subsequent request sees a revoked/demoted session.
    with tempfile.TemporaryDirectory() as directory:
        path = str(Path(directory) / "read.db")
        with closing(sqlite3.connect(path)) as read, closing(sqlite3.connect(path)) as write:
            read.execute("PRAGMA journal_mode=WAL")
            for db in (read,write):
                db.execute("PRAGMA foreign_keys=ON")
            apply(read,MIGRATIONS)
            seed(read)
            read.execute("BEGIN")
            assert permitted(read,"session-2")
            write.execute("UPDATE users SET role='user' WHERE id=2")
            write.execute("DELETE FROM user_sessions WHERE user_id=2")
            write.commit()
            assert permitted(read,"session-2")  # old coherent read snapshot
            assert read.execute(CONTENT,(3,1,True)).fetchone()[1] == "SECRET-HTML"
            read.commit()
            read.execute("BEGIN")
            assert not permitted(read,"session-2")
            assert read.execute(CONTENT,(3,1,False)).fetchone() is None
            read.commit()
            assert_integrity(read)
    print("PASS: two WAL connections, coherent in-flight read snapshot and revoked-session denial on the next request")


if __name__ == "__main__":
    test_queries()
    snapshot_test()
