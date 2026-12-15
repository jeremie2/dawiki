"""Opt-in real HTTP smoke test on temporary storage and SQLite, not wiki-attachments.db.

Build the binary first (cargo build --locked), stop the normal DaWiki server,
then run this test from the project root.
"""
import os
from pathlib import Path
import socket
import sqlite3
import struct
import subprocess
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.request import urlopen
import zlib

PROJECT = Path(__file__).resolve().parents[1]
BASE = "http://127.0.0.1:3000"


def png(rgb):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(b"\0" + bytes(rgb)))
            + chunk(b"IEND", b""))


def fetch(path):
    try:
        with urlopen(BASE + path, timeout=2) as r:
            return r.status, r.headers, r.read()
    except HTTPError as r:
        with r:
            return r.code, r.headers, r.read()


def check(path, expected_status, expected_body=None):
    status, headers, body = fetch(path)
    assert status == expected_status, (path, status, expected_status)
    assert headers["Cache-Control"] == "no-store", headers
    if expected_status == 200:
        assert headers["Content-Type"] == "image/png", headers
        assert headers["X-Content-Type-Options"] == "nosniff", headers
    if expected_body is not None:
        assert body == expected_body


def main():
    binary = PROJECT / "target/debug/dawiki"
    if not binary.is_file():
        raise SystemExit("Compila prima con cargo build --locked")
    # Refuse to run against an already-running development server.
    with socket.socket() as sock:
        sock.settimeout(1)
        if sock.connect_ex(("127.0.0.1", 3000)) == 0:
            raise SystemExit("Ferma il server sulla porta 3000 prima del test")

    with tempfile.TemporaryDirectory(prefix="dawiki-media-http-") as directory:
        root = Path(directory)
        db_path = root / "test.db"
        db_path.touch()
        storage = root / "media"
        env = os.environ.copy()
        env.update(DATABASE_URL="sqlite://" + str(db_path),
                   ATTACHMENTS_DIR=str(storage), ATTACHMENTS_MAX_BYTES="1048576")
        log_path = root / "server.log"
        with log_path.open("w+") as log:
            process = subprocess.Popen([str(binary)], cwd=PROJECT, env=env,
                                       stdout=log, stderr=subprocess.STDOUT)
            try:
                for _ in range(100):
                    if process.poll() is not None:
                        raise AssertionError("Il server di collaudo si è arrestato")
                    try:
                        status, headers, _ = fetch("/~media/999/absent.png")
                        if status == 404 and headers["Cache-Control"] == "no-store":
                            break
                    except (URLError, TimeoutError):
                        pass
                    time.sleep(.1)
                else:
                    raise AssertionError("Il server di collaudo non risponde")

                assert storage.is_dir()
                first, second = png((255, 0, 0)), png((0, 0, 255))
                a, b = "a" * 64, "b" * 64

                # Trusted test fixtures: normal users cannot yet upload.
                (storage / a).write_bytes(first)
                (storage / b).write_bytes(second)
                from contextlib import closing
                with closing(sqlite3.connect(db_path)) as db:
                    db.execute("PRAGMA foreign_keys=ON")
                    db.execute("INSERT INTO pages(id,path,title,markdown) VALUES(1,'Owner','Owner','')")
                    aid = db.execute(
                        """INSERT INTO attachments(owner_page_id,file_name,active_storage_key,
                        active_media_type,active_size_bytes,active_uploaded_at)
                        VALUES (1,'picture.png',?,'image/png',?,CURRENT_TIMESTAMP)""",
                        (a, len(first))).lastrowid
                    db.commit()
                    url = f"/~media/{aid}/picture.png"
                    check(url, 200, first)
                    check(f"/~media/{aid}/wrong.png", 404)
                    check(f"/~media/{aid}/Picture.png", 404)
                    check("/~media/999/absent.png", 404)
                    assert fetch(f"/~media/{aid}/%2e%2e%2fsecret.png")[0] in (400, 404)
                    db.execute("UPDATE pages SET path='Renamed' WHERE id=1")
                    db.commit()
                    check(url, 200, first)

                    db.execute("""UPDATE attachments SET active_storage_key=NULL,
                        active_media_type=NULL,active_size_bytes=NULL,
                        active_uploaded_at=NULL,active_uploaded_by=NULL WHERE id=?""", (aid,))
                    db.execute("""INSERT INTO attachment_trash
                        (attachment_id,storage_key,media_type,size_bytes,uploaded_at)
                        VALUES(?,?,'image/png',?,CURRENT_TIMESTAMP)""", (aid, a, len(first)))
                    db.commit()
                    check(url, 404)
                    assert (storage / a).read_bytes() == first

                    db.execute("""UPDATE attachments SET active_storage_key=?,
                        active_media_type='image/png',active_size_bytes=?,
                        active_uploaded_at=CURRENT_TIMESTAMP WHERE id=?""", (b, len(second), aid))
                    db.commit()
                    check(url, 200, second)
                    (storage / b).unlink()
                    check(url, 404)
                    # A corrupt file must not be served as an image.
                    (storage / b).write_bytes(b"X" * len(second))
                    check(url, 500)
                    assert (storage / a).read_bytes() == first
                    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
                print("PASS: real media HTTP route, exact identity, rename, no-store, trash, reactivation and missing/corrupt file")
            except Exception:
                log.flush()
                print(log_path.read_text(encoding="utf-8", errors="replace"))
                raise
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
