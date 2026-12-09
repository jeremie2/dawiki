"""Regression checks for the persistent render cache migration (disposable SQLite)."""
from pathlib import Path

from metadata_migrations import (
    apply, assert_integrity, database, legacy_fixture, must_reject, schema,
)

MIGRATIONS = sorted((Path(__file__).resolve().parents[1] / "migrations").glob("*.sql"))
CACHE = "20261209100000_add_render_cache.sql"
OLD = [p for p in MIGRATIONS if p.name < CACHE]
NEW = [p for p in MIGRATIONS if p.name == CACHE]
assert len(NEW) == 1
CACHE_COLUMNS = {"html", "toc_html", "render_version"}


def snapshot(db):
    """Include every pre-existing table and all its original columns."""
    tables = db.execute(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'"
    ).fetchall()
    result = {}
    for (table,) in tables:
        columns = [r[1] for r in db.execute(f"PRAGMA table_info({table})")
                   if not (table == "pages" and r[1] in CACHE_COLUMNS)]
        result[table] = db.execute(
            f"SELECT {','.join(columns)} FROM {table} ORDER BY {','.join(columns)}"
        ).fetchall()
    return result


def cache(db, page_id):
    return db.execute(
        "SELECT html,toc_html,render_version FROM pages WHERE id=?", (page_id,)
    ).fetchone()


def main():
    with database() as fresh, database() as upgraded:
        apply(fresh, OLD + NEW)
        assert_integrity(fresh)
        assert CACHE_COLUMNS <= {r[1] for r in fresh.execute("PRAGMA table_info(pages)")}
        assert CACHE_COLUMNS.isdisjoint(
            {r[1] for r in fresh.execute("PRAGMA table_info(page_revisions)")}
        )
        print("PASS: fresh database, cache columns on current pages only")

        apply(upgraded, OLD)
        legacy_fixture(upgraded)
        upgraded.execute("UPDATE pages SET forum_topic_id=123 WHERE id=1")
        upgraded.execute("UPDATE page_revisions SET forum_topic_id=123 WHERE id=11")
        upgraded.execute("INSERT INTO page_ubuntu_releases VALUES (1,'24.04')")
        upgraded.execute("INSERT INTO page_revision_ubuntu_releases VALUES (11,'24.04')")
        upgraded.execute(
            "INSERT INTO pages(id,path,title,markdown) VALUES (2,'Vuota','Vuota','')"
        )
        upgraded.execute(
            "INSERT INTO page_revisions(page_id,revision_number,title,markdown) "
            "VALUES (2,1,'Vuota','')"
        )
        upgraded.commit()
        before = snapshot(upgraded)
        apply(upgraded, NEW)
        assert snapshot(upgraded) == before
        assert schema(fresh) == schema(upgraded)
        assert cache(upgraded, 1) == (None, None, None)
        assert cache(upgraded, 2) == (None, None, None)
        assert_integrity(upgraded)
        print("PASS: populated migration preserves all prior data; no automatic backfill")

        upgraded.execute(
            "INSERT INTO pages(id,path,title,markdown) VALUES (3,'Nuova','Nuova','# Titolo')"
        )
        assert cache(upgraded, 3) == (None, None, None)

        # Missing cache is distinct from a legitimately empty rendered result.
        upgraded.execute(
            "UPDATE pages SET html='',toc_html='',render_version=1 WHERE id=2"
        )
        assert cache(upgraded, 2) == ("", "", 1)

        # Cache values must be written, cleared or replaced together.
        upgraded.execute(
            "UPDATE pages SET html='<p>guida</p>',toc_html='',render_version=1 WHERE id=1"
        )
        assert cache(upgraded, 1) == ("<p>guida</p>", "", 1)
        for column, value in (("html", None), ("toc_html", None),
                              ("render_version", None), ("render_version", 0),
                              ("render_version", -1), ("render_version", 1.5),
                              ("render_version", "invalid"), ("html", b"x"),
                              ("toc_html", b"x")):
            must_reject(upgraded, f"UPDATE pages SET {column}=? WHERE id=1", (value,))
        for column, value in (("html", "partial"), ("toc_html", "partial"),
                              ("render_version", 1)):
            must_reject(upgraded, f"UPDATE pages SET {column}=? WHERE id=3", (value,))
        must_reject(upgraded,
                    "INSERT INTO pages(path,title,markdown,html,toc_html) "
                    "VALUES ('Parziale','Parziale','test','','')")
        assert cache(upgraded, 1) == ("<p>guida</p>", "", 1)

        upgraded.execute("SAVEPOINT change_cache")
        upgraded.execute(
            "UPDATE pages SET html='new',toc_html='new',render_version=2 WHERE id=1"
        )
        assert cache(upgraded, 1) == ("new", "new", 2)
        upgraded.execute("ROLLBACK TO change_cache")
        upgraded.execute("RELEASE change_cache")
        assert cache(upgraded, 1) == ("<p>guida</p>", "", 1)
        upgraded.execute(
            "UPDATE pages SET html=NULL,toc_html=NULL,render_version=NULL WHERE id=1"
        )
        assert cache(upgraded, 1) == (None, None, None)
        # Discarding the cache must not alter any canonical page or history.
        after = snapshot(upgraded)
        assert [r for r in after["pages"] if r[0] != 3] == before["pages"]
        assert {k: v for k, v in after.items() if k != "pages"} == {
            k: v for k, v in before.items() if k != "pages"
        }
        assert_integrity(upgraded)
        print("PASS: defaults, cache constraints, empty output, rollback and invalidation")


if __name__ == "__main__":
    main()
