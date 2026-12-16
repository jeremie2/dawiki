"""Model checks on disposable SQLite databases; no application or binary storage."""
from pathlib import Path

from metadata_migrations import (
    apply, assert_integrity, database, legacy_fixture, must_reject, schema,
)

MIGRATIONS = sorted((Path(__file__).resolve().parents[1] / "migrations").glob("*.sql"))
NAME = "20261215100000_create_attachments.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1

KEY_A, KEY_B, KEY_C = (c * 64 for c in "abc")
CLEAR = """UPDATE attachments SET active_storage_key=NULL, active_media_type=NULL,
active_size_bytes=NULL, active_uploaded_at=NULL, active_uploaded_by=NULL WHERE id=?"""
PUBLISH = """UPDATE attachments SET active_storage_key=?, active_media_type=?,
active_size_bytes=?, active_uploaded_at=?, active_uploaded_by=? WHERE id=?"""


def snapshot(db, tables):
    return {t: db.execute(f"SELECT * FROM {t} ORDER BY rowid").fetchall()
            for t in tables}


def active(db, aid):
    return db.execute(
        """SELECT active_storage_key,active_media_type,active_size_bytes,
        active_uploaded_at,active_uploaded_by FROM attachments WHERE id=?""", (aid,)
    ).fetchone()


def move_to_trash(db, aid):
    """Simulate metadata movement only, in the caller's transaction."""
    file = active(db, aid)
    assert file and file[0] is not None
    db.execute(CLEAR, (aid,))
    return db.execute(
        """INSERT INTO attachment_trash
        (attachment_id,storage_key,media_type,size_bytes,uploaded_at,uploaded_by,trashed_by)
        VALUES(?,?,?,?,?,?,1)""", (aid, *file)
    ).lastrowid


def publish(db, aid, key):
    db.execute(PUBLISH, (key, "image/png", 100, "2026-12-15 12:00:00", 1, aid))


def statuses(db):
    return db.execute(
        """SELECT r.page_id,r.attachment_id,r.file_name,a.active_storage_key IS NOT NULL
        FROM attachment_references r LEFT JOIN attachments a
        ON a.id=r.attachment_id AND a.file_name=r.file_name
        ORDER BY r.page_id,r.attachment_id,r.file_name"""
    ).fetchall()


def main():
    with database() as fresh, database() as upgraded:
        apply(fresh, OLD + NEW)
        assert_integrity(fresh)
        for t in ("attachments", "attachment_trash", "attachment_references"):
            assert fresh.execute(f"SELECT COUNT(*) FROM {t}").fetchone() == (0,)
        print("PASS: fresh database, three empty attachment tables")

        apply(upgraded, OLD)
        legacy_fixture(upgraded)
        upgraded.execute("UPDATE pages SET html='<p>cache</p>',toc_html='',render_version=1 WHERE id=1")
        upgraded.execute("UPDATE pages SET forum_topic_id=123 WHERE id=1")
        upgraded.execute("INSERT INTO page_ubuntu_releases VALUES (1,'24.04')")
        upgraded.execute("INSERT INTO page_revision_ubuntu_releases VALUES (11,'24.04')")
        upgraded.commit()
        tables = [t for (t,) in upgraded.execute(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'"
        )]
        before = snapshot(upgraded, tables)
        apply(upgraded, NEW)
        assert snapshot(upgraded, tables) == before
        assert schema(upgraded) == schema(fresh)
        assert_integrity(upgraded)
        print("PASS: upgrade preserves all old tables, revisions, metadata, locks and cache")

        db = upgraded
        db.execute("INSERT INTO pages(id,path,title,markdown) VALUES (2,'Other','Other',''),(3,'Third','Third','')")
        aid = db.execute("INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'settings.png')").lastrowid
        publish(db, aid, KEY_A)
        other = db.execute("INSERT INTO attachments(owner_page_id,file_name) VALUES(2,'settings.png')").lastrowid
        assert other != aid
        assert active(db, other) == (None,) * 5
        must_reject(db, "INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'settings.png')")
        must_reject(db, "INSERT INTO attachments(owner_page_id,file_name) VALUES(999,'file.png')")
        for name in ("", " ", ".", "..", "a/b.png", "a\\b.png", "bad\x00.png"):
            must_reject(db, "INSERT INTO attachments(owner_page_id,file_name) VALUES(1,?)", (name,))
        for column, value in (
            ("active_storage_key", None), ("active_storage_key", "z"*64),
            ("active_storage_key", "a"*63), ("active_storage_key", "a"*64+"\x00"),
            ("active_media_type", None), ("active_size_bytes", None),
            ("active_size_bytes", 0), ("active_size_bytes", 1.5),
            ("active_uploaded_at", None), ("active_uploaded_by", 999),
        ):
            must_reject(db, f"UPDATE attachments SET {column}=? WHERE id=?", (value, aid))
        must_reject(db, "UPDATE attachments SET active_size_bytes=100 WHERE id=?", (other,))
        must_reject(db, PUBLISH, (KEY_A,"image/png",100,"2026-12-15",1,other))
        must_reject(db, "UPDATE attachments SET file_name='new.png' WHERE id=?", (aid,))
        must_reject(db, "UPDATE attachments SET id=100 WHERE id=?", (aid,))
        must_reject(db, "DELETE FROM pages WHERE id=1")
        must_reject(db, "DELETE FROM attachments WHERE id=?", (aid,))
        must_reject(db, """INSERT INTO attachment_trash
            (attachment_id,storage_key,media_type,size_bytes,uploaded_at)
            VALUES(?,?,'image/png',100,'2026-12-15')""", (aid, KEY_A))
        print("PASS: stable identity, ownership, active metadata, storage and filename constraints")

        db.executemany("INSERT INTO attachment_references VALUES(?,?,?)", [
            (1, aid, "settings.png"), (3, aid, "settings.png"),
            (3, aid, "wrong.png"), (3, 999, "missing.png"),
        ])
        must_reject(db, "INSERT INTO attachment_references VALUES(1,?,'settings.png')", (aid,))
        must_reject(db, "INSERT INTO attachment_references VALUES(999,?,'settings.png')", (aid,))
        expected = [(1,aid,"settings.png",1), (3,aid,"settings.png",1),
                    (3,aid,"wrong.png",0), (3,999,"missing.png",0)]
        assert statuses(db) == expected
        db.execute("UPDATE pages SET path='Renamed' WHERE id=1")
        assert statuses(db) == expected
        db.commit()

        # Overwrite: original metadata moves to trash; same identity, same URLs.
        first_trash = move_to_trash(db, aid)
        publish(db, aid, KEY_B)
        db.commit()
        assert statuses(db) == expected
        assert active(db, aid)[0] == KEY_B
        assert db.execute("SELECT storage_key,trashed_by FROM attachment_trash WHERE id=?",
                          (first_trash,)).fetchone() == (KEY_A,1)
        must_reject(db, PUBLISH, (KEY_A,"image/png",100,"2026-12-15",1,other))
        must_reject(db, "UPDATE attachment_trash SET storage_key=? WHERE id=?", (KEY_B,first_trash))
        must_reject(db, "UPDATE attachment_trash SET size_bytes=NULL WHERE id=?", (first_trash,))
        print("PASS: overwrite preserves ID, references and old-file metadata")

        # Restore by exchanging active and discarded metadata.
        db.execute("SAVEPOINT restore_file")
        old = db.execute("""SELECT storage_key,media_type,size_bytes,uploaded_at,uploaded_by
                          FROM attachment_trash WHERE id=?""", (first_trash,)).fetchone()
        db.execute("DELETE FROM attachment_trash WHERE id=?", (first_trash,))
        move_to_trash(db, aid)
        db.execute(PUBLISH, (*old, aid))
        assert active(db, aid)[0] == KEY_A
        assert statuses(db) == expected
        db.execute("ROLLBACK TO restore_file")
        db.execute("RELEASE restore_file")
        assert active(db, aid)[0] == KEY_B
        assert db.execute("SELECT storage_key FROM attachment_trash WHERE id=?",
                          (first_trash,)).fetchone() == (KEY_A,)
        assert statuses(db) == expected

        # Repeat and commit the same exchange, not just the dry run.
        db.execute("DELETE FROM attachment_trash WHERE id=?", (first_trash,))
        replacement_trash = move_to_trash(db, aid)
        db.execute(PUBLISH, (*old, aid))
        db.commit()
        assert active(db, aid)[0] == KEY_A
        assert db.execute("SELECT storage_key FROM attachment_trash WHERE id=?",
                          (replacement_trash,)).fetchone() == (KEY_B,)
        assert statuses(db) == expected

        # Ordinary trash hides the image but never erases usage.
        move_to_trash(db, aid)
        assert statuses(db) == [(p,i,n,0) for p,i,n,_ in expected]
        must_reject(db, "DELETE FROM attachments WHERE id=?", (aid,))
        must_reject(db, "INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'settings.png')")
        publish(db, aid, KEY_C)  # upload with same name reuses original ID
        assert statuses(db) == expected
        assert active(db, aid)[0] == KEY_C
        print("PASS: restore/rollback, ordinary trash, same-name reactivation and missing URLs")

        # Permanent deletion concerns discarded bytes, not the public identity.
        db.execute("DELETE FROM attachment_trash WHERE attachment_id=?", (aid,))
        assert active(db, aid)[0] == KEY_C
        assert statuses(db) == expected
        db.execute("DELETE FROM pages WHERE id=3")
        assert statuses(db) == [expected[0]]
        db.execute("DELETE FROM attachments WHERE id=?", (other,))  # inactive, no files
        new = db.execute("INSERT INTO attachments(owner_page_id,file_name) VALUES(2,'new.png')").lastrowid
        assert new > other   # AUTOINCREMENT: automatic identities not recycled
        # The stable identity remains even if there is no active or trashed file.
        move_to_trash(db, aid)
        db.execute("DELETE FROM attachment_trash WHERE attachment_id=?", (aid,))
        assert active(db, aid) == (None,) * 5
        assert statuses(db) == [(1,aid,"settings.png",0)]
        must_reject(db, "INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'settings.png')")
        assert_integrity(db)
        print("PASS: deletion of trash, reference cascade, non-reused IDs and integrity")


if __name__ == "__main__":
    main()
