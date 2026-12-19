"""End-to-end maintenance test on a private temporary copy of a migrated DB.

The original database is only opened read-only for a SQLite backup.
Run on the small development database, with the server stopped.
"""
import argparse
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

CACHE_COLUMNS = {"html", "toc_html", "render_version"}


def quoted(name):
    return '"' + name.replace('"', '""') + '"'


def editorial_snapshot(db):
    result = {}
    for (table,) in db.execute(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'"
    ):
        if table == "attachment_references":
            continue  # Derived alongside HTML/TOC; checked separately below.
        cols = [
            quoted(row[1]) for row in db.execute(f"PRAGMA table_info({quoted(table)})")
            if not (table == "pages" and row[1] in CACHE_COLUMNS)
        ]
        names = ",".join(cols)
        result[table] = db.execute(
            f"SELECT {names} FROM {quoted(table)} ORDER BY {names}"
        ).fetchall()
    return result


def cache_snapshot(db):
    return {
        row[0]: tuple(row[1:]) for row in db.execute(
            "SELECT id,html,toc_html,render_version FROM pages ORDER BY id"
        )
    }


def reference_snapshot(db):
    return db.execute("""SELECT page_id,attachment_id,file_name FROM attachment_references
        ORDER BY page_id,attachment_id,file_name""").fetchall()


def assert_integrity(db):
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []


def run_rebuild(binary, copy, version, expected, force=False):
    env = os.environ.copy()
    # Explicit environment wins over .env; use a different working directory too.
    env["DATABASE_URL"] = "sqlite://" + str(copy)
    command = [str(binary), "--rebuild-render-cache"]
    if force:
        command.append("--force")
    result = subprocess.run(
        command, cwd=copy.parent, env=env, text=True, capture_output=True, timeout=120
    )
    if result.returncode:
        raise RuntimeError(f"Maintenance command failed ({result.returncode}): {result.stderr}")
    required = [
        f"Versione del renderer: {version}",
        f"Pagine selezionate: {expected}",
        f"Cache rigenerate: {expected}",
        "Pagine saltate (variate o già aggiornate): 0",
        "Cache ancora mancanti/obsolete: 0",
    ]
    lines = result.stdout.splitlines()
    assert all(line in lines for line in required), result.stdout


def check(binary, original, version):
    with tempfile.TemporaryDirectory(prefix="dawiki-cache-cli-") as directory:
        copy = Path(directory) / "collaudo.db"
        # SQLite's backup API copies a consistent snapshot, including WAL content.
        with closing(sqlite3.connect(original.as_uri() + "?mode=ro", uri=True)) as src:
            with closing(sqlite3.connect(copy)) as dst:
                src.backup(dst)

        with closing(sqlite3.connect(copy)) as db:
            assert_integrity(db)
            before = editorial_snapshot(db)
            original_cache = cache_snapshot(db)
            original_refs = reference_snapshot(db)
            assert len(original_cache) >= 2, "Use a development DB with at least two pages."
            assert all(
                html is not None and toc is not None and ver == version
                for html, toc, ver in original_cache.values()
            ), "First rebuild all caches in the development database."

        run_rebuild(binary, copy, version, expected=0)
        with closing(sqlite3.connect(copy)) as db:
            assert editorial_snapshot(db) == before
            assert cache_snapshot(db) == original_cache
            assert reference_snapshot(db) == original_refs
        print("PASS: CLI idempotence on a fully cached database")

        # Only the temporary copy receives simulated missing and obsolete caches.
        ids = sorted(original_cache)
        with closing(sqlite3.connect(copy)) as db:
            db.execute("UPDATE pages SET html=NULL,toc_html=NULL,render_version=NULL WHERE id=?", (ids[0],))
            db.execute(
                "UPDATE pages SET html='<p>OLD</p>',toc_html='',render_version=? WHERE id=?",
                (version + 1, ids[-1]),
            )
            db.commit()
        run_rebuild(binary, copy, version, expected=2)
        with closing(sqlite3.connect(copy)) as db:
            assert editorial_snapshot(db) == before
            assert cache_snapshot(db) == original_cache
            assert reference_snapshot(db) == original_refs
        print("PASS: missing/obsolete caches rebuilt to identical bytes")

        # Force repairs even a same-version cache (synthetic corruption).
        with closing(sqlite3.connect(copy)) as db:
            db.execute("UPDATE pages SET html='<p>MARKER</p>' WHERE id=?", (ids[0],))
            # Deliberately corrupt the derived usage index too.
            db.execute("DELETE FROM attachment_references WHERE page_id=?", (ids[0],))
            db.execute("INSERT INTO attachment_references VALUES(?,999999,'marker.png')", (ids[0],))
            db.commit()
        run_rebuild(binary, copy, version, expected=len(ids), force=True)
        with closing(sqlite3.connect(copy)) as db:
            assert editorial_snapshot(db) == before
            assert cache_snapshot(db) == original_cache
            assert reference_snapshot(db) == original_refs
            assert_integrity(db)
        print(f"PASS: force rebuild ({len(ids)} pages), same HTML/TOC and all editorial data")
        print("PASS: database integrity and foreign keys; original DB unchanged by this test")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("database", type=Path, help="fully cached development database")
    parser.add_argument("--binary", type=Path, default=Path("target/release/dawiki"))
    parser.add_argument("--version", type=int, default=3)
    args = parser.parse_args()
    original = args.database.resolve(strict=True)
    binary = args.binary.resolve(strict=True)
    if not original.is_file() or not binary.is_file() or args.version <= 0:
        parser.error("Expected an existing database, binary, and a positive renderer version.")
    check(binary, original, args.version)


if __name__ == "__main__":
    main()
