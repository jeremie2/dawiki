"""SQL-level regression checks: use disposable databases, never the live wiki."""
from pathlib import Path

from attachment_migrations import snapshot
from metadata_migrations import (
    apply, assert_integrity, database, legacy_fixture, must_reject, schema,
)

MIGRATIONS = sorted((Path(__file__).resolve().parents[1] / "migrations").glob("*.sql"))
NAME = "20261222130000_create_categories.sql"
OLD = [p for p in MIGRATIONS if p.name < NAME]
NEW = [p for p in MIGRATIONS if p.name == NAME]
assert len(NEW) == 1

EXPECTED = {
    "guide": (
        "Accessibilità", "Amministrazione", "Emulatori", "Giochi", "Grafica",
        "Hardware", "InstallazioneSistema", "Internet", "Multimedia",
        "Produttivita", "Programmazione", "Radioamatori", "Scienza", "Server",
        "Sicurezza", "Virtualizzazione",
    ),
    "servizio": ("Homepage", "NuoviDocumenti", "DaRevisionare", "WikiDoc"),
    "comunita": (
        "GruppoConsiglio", "GruppoDoc", "GruppoForum", "GruppoIrc",
        "GruppoPromozione", "GruppoSistemisti", "GruppoSviluppo",
        "GruppoTraduzione", "GruppoWeb",
    ),
}


def assert_catalog(db):
    assert set(db.execute("SELECT name, category_group FROM categories")) == {
        (name, group) for group, names in EXPECTED.items() for name in names
    }
    assert db.execute("SELECT COUNT(*) FROM categories").fetchone() == (29,)
    for table in ("page_categories", "page_revision_categories"):
        assert db.execute(f"SELECT COUNT(*) FROM {table}").fetchone() == (0,)


def category(db, name):
    return db.execute("SELECT id FROM categories WHERE name=?", (name,)).fetchone()[0]


def fixture(db):
    legacy_fixture(db)
    db.execute("UPDATE pages SET forum_topic_id=123,html='<p>Video</p>',toc_html='',render_version=3 WHERE id=1")
    db.execute("INSERT INTO page_ubuntu_releases VALUES(1,'24.04')")
    db.execute("INSERT INTO page_revision_ubuntu_releases VALUES(11,'24.04')")
    db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(2,'Archived','Archived','old'),(3,'Consumer','Consumer','new')")
    db.execute("UPDATE pages SET trashed_at='2026-12-20 12:00:00',trashed_by=1 WHERE id=2")
    db.execute("INSERT INTO page_revisions(id,page_id,revision_number,title,markdown) VALUES(12,2,1,'Archived','old')")
    db.execute("INSERT INTO page_redirects(source_path,target_page_id) VALUES('OldVideo',1)")
    db.execute("INSERT INTO retired_page_ids VALUES(50)")
    db.execute("""INSERT INTO attachments(id,owner_page_id,file_name,active_storage_key,
        active_media_type,active_size_bytes,active_uploaded_at,active_uploaded_by)
        VALUES(10,1,'video.png',?,'image/png',100,'2026-12-20',1)""", ("a" * 64,))
    db.execute("""INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at)
        VALUES(10,?,'image/png',99,'2026-12-19')""", ("b" * 64,))
    db.execute("INSERT INTO attachment_references VALUES(3,10,'video.png')")
    db.commit()


def main():
    with database() as fresh, database() as db:
        apply(fresh, OLD + NEW)
        assert_catalog(fresh)
        assert_integrity(fresh)
        print("PASS: fresh database, all 29 categories in the correct groups")

        apply(db, OLD)
        fixture(db)
        tables = [t for t, in db.execute(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'"
        )]
        # AUTOINCREMENT creates new sequence metadata, but existing counters must survive.
        old_sequences = dict(db.execute("SELECT name,seq FROM sqlite_sequence"))
        before = snapshot(db, tables)
        apply(db, NEW)
        assert snapshot(db, tables) == before
        sequences = dict(db.execute("SELECT name,seq FROM sqlite_sequence"))
        assert all(sequences[k] == v for k, v in old_sequences.items())
        assert schema(db) == schema(fresh)
        assert_catalog(db)
        assert_integrity(db)
        print("PASS: upgrade preserves existing pages, revisions, metadata, locks, caches, attachments, redirects and trash")

        hw = category(db, "Hardware")
        review = category(db, "DaRevisionare")
        insert = "INSERT INTO categories(name,category_group) VALUES(?,?)"
        for name in ("", " ", " padded", "padded ", ".", "..", "a/b", "a\\b",
                     "a\x00b", "a\tb", "a\nb", "a\rb", "a?b", "a#b", "a%b",
                     "a" * 101, None, "Hardware", "hardware"):
            must_reject(db, insert, (name, "guide"))
        for group in ("", "other", None):
            must_reject(db, insert, ("Valid", group))
        must_reject(db, "UPDATE categories SET id=100 WHERE id=?", (hw,))
        must_reject(db, "UPDATE categories SET rowid=100 WHERE id=?", (hw,))
        unused = db.execute(insert, ("Nuova Categoria", "guide")).lastrowid
        db.execute("DELETE FROM categories WHERE id=?", (unused,))
        assert db.execute(insert, ("Categoria Nuova", "servizio")).lastrowid > unused
        print("PASS: valid catalog names and groups, unique names, immutable identities and automatic ID allocation")

        # Many-to-many relationships; having no category is equally valid.
        db.executemany("INSERT INTO page_categories VALUES(?,?)",
                       [(1, hw), (1, review), (2, hw)])
        for page_id, category_id in ((1, hw), (999, hw), (1, 999), (None, hw), (1, None)):
            must_reject(db, "INSERT INTO page_categories VALUES(?,?)", (page_id, category_id))
        assert db.execute("SELECT page_id FROM page_categories WHERE category_id=? ORDER BY page_id",
                          (hw,)).fetchall() == [(1,), (2,)]
        assert db.execute("SELECT id FROM pages WHERE NOT EXISTS (SELECT 1 FROM page_categories WHERE page_id=pages.id)").fetchall() == [(3,)]
        must_reject(db, "DELETE FROM categories WHERE id=?", (hw,))

        # Model independent revision snapshots; the Rust writer is added in Step 2.
        db.execute("INSERT INTO page_revision_categories SELECT 11,category_id FROM page_categories WHERE page_id=1")
        for rev_id, category_id in ((11, hw), (999, hw), (11, 999), (None, hw), (11, None)):
            must_reject(db, "INSERT INTO page_revision_categories VALUES(?,?)", (rev_id, category_id))
        db.execute("DELETE FROM page_categories WHERE page_id=1 AND category_id=?", (review,))
        assert db.execute("SELECT category_id FROM page_revision_categories WHERE revision_id=11 ORDER BY category_id").fetchall() == [(hw,), (review,)]
        must_reject(db, "DELETE FROM categories WHERE id=?", (review,))
        db.execute("UPDATE categories SET name='HardwareNuovo',category_group='servizio' WHERE id=?", (hw,))
        assert category(db, "HardwareNuovo") == hw
        assert db.execute("SELECT category_id FROM page_categories WHERE page_id=1").fetchone() == (hw,)
        assert db.execute("SELECT category_id FROM page_revision_categories WHERE revision_id=11 AND category_id=?", (hw,)).fetchone() == (hw,)
        db.execute("UPDATE pages SET path='Hardware/VideoNuovo' WHERE id=1")
        db.execute("UPDATE pages SET trashed_at='2026-12-22 12:00:00' WHERE id=1")
        assert db.execute("SELECT category_id FROM page_categories WHERE page_id=1").fetchone() == (hw,)
        db.execute("UPDATE pages SET trashed_at=NULL WHERE id=1")
        assert db.execute("SELECT category_id FROM page_categories WHERE page_id=1").fetchone() == (hw,)
        print("PASS: optional multiple memberships, independent historical snapshots, rename/trash/restore retain associations")

        # An application can atomically replace current memberships and append a revision.
        db.execute("SAVEPOINT edit")
        db.execute("DELETE FROM page_categories WHERE page_id=1")
        db.execute("INSERT INTO page_categories VALUES(1,?)", (review,))
        rid = db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown)
                            SELECT id,3,title,markdown FROM pages WHERE id=1""").lastrowid
        db.execute("INSERT INTO page_revision_categories SELECT ?,category_id FROM page_categories WHERE page_id=1", (rid,))
        db.execute("ROLLBACK TO edit")
        db.execute("RELEASE edit")
        assert db.execute("SELECT category_id FROM page_categories WHERE page_id=1").fetchall() == [(hw,)]
        assert not db.execute("SELECT 1 FROM page_revision_categories WHERE revision_id=?", (rid,)).fetchall()

        db.execute("INSERT INTO page_revision_categories VALUES(12,?)", (hw,))
        db.execute("DELETE FROM pages WHERE id=2")
        assert not db.execute("SELECT 1 FROM page_categories WHERE page_id=2").fetchall()
        assert not db.execute("SELECT 1 FROM page_revision_categories WHERE revision_id=12").fetchall()
        assert db.execute("SELECT id FROM categories WHERE id=?", (hw,)).fetchone() == (hw,)
        assert db.execute("SELECT category_id FROM page_categories WHERE page_id=1").fetchall() == [(hw,)]
        db.execute("DELETE FROM page_revisions WHERE id=11")
        assert not db.execute("SELECT 1 FROM page_revision_categories WHERE revision_id=11").fetchall()
        db.execute("DELETE FROM categories WHERE id=?", (review,))
        db.commit()
        assert_integrity(db)
        print("PASS: atomic rollback, cascades remove only associated rows, historical references protect the catalog")


if __name__ == "__main__":
    main()
