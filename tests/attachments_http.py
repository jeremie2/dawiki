"""Real upload/list/renderer smoke test, isolated from the development wiki.
Build with cargo build --locked and stop the normal server (port 3000).
"""
from contextlib import closing
import hashlib
from html import unescape
import http.client
import json
import os
from pathlib import Path
import re
import socket
import sqlite3
import subprocess
import tempfile
import time
from urllib.parse import urlencode

from media_http import png

PROJECT = Path(__file__).resolve().parents[1]
PAGE = "/Hardware/Video/Amd"
LIST = "/~allegati" + PAGE
PROTECTED = "/~allegati/Protected"
RAW_USER = "a" * 64
RAW_STAFF = "b" * 64
RAW_ADMIN = "c" * 64


def request(path, method="GET", body=None, headers=None, session=None):
    headers = dict(headers or {})
    if session is not None:
        headers["Cookie"] = "dawiki_session=" + session
    connection = http.client.HTTPConnection("127.0.0.1", 3000, timeout=10)
    try:
        connection.request(method, path, body=body, headers=headers)
        response = connection.getresponse()
        return response.status, response.headers, response.read()
    finally:
        connection.close()


def text(response):
    return unescape(response[2].decode("utf-8"))


def expect(response, status):
    assert response[0] == status, (response[0], status, response[2][:600])
    return response


def api(response, status=200):
    response = expect(response, status)
    assert response[1]["Content-Type"].startswith("application/json")
    assert response[1]["Cache-Control"] == "no-store"
    return json.loads(response[2])


def csrf_for(path, session):
    response = expect(request(path, session=session), 200)
    assert response[1]["Cache-Control"] == "no-store"
    match = re.search(r'name="csrf"\s+value="([a-f0-9]{64})"', text(response))
    assert match, "Missing upload CSRF token"
    return match.group(1)


def multipart(parts):
    boundary = "dawiki-upload-smoke-test-boundary"
    body = bytearray()
    for name, filename, data in parts:
        body.extend(f"--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"".encode())
        if filename is not None:
            # Deliberately misleading MIME header: the decoder must identify content.
            body.extend(f'; filename="{filename}"\r\nContent-Type: application/octet-stream'.encode())
        body.extend(b"\r\n\r\n" + data + b"\r\n")
    body.extend(f"--{boundary}--\r\n".encode())
    return bytes(body), {"Content-Type": f"multipart/form-data; boundary={boundary}"}


def upload(path, session, csrf, name, data, extra=False, reverse=False, confirmation=None):
    parts = [("csrf", None, csrf.encode())]
    if confirmation is not None:
        parts.append(("confirmation", None, confirmation.encode()))
    parts.append(("file", name, data))
    if extra:
        parts.append(("file", "other.png", data))
    if reverse:
        parts.reverse()
    body, headers = multipart(parts)
    return request(path, "POST", body, headers, session)


def fixtures(db):
    db.execute("PRAGMA foreign_keys=ON")
    db.execute("""INSERT INTO users (id,nickname,email,role) VALUES
        (1,'testuser','testuser@example.invalid','user'),
        (2,'teststaff','teststaff@example.invalid','staff'),
        (3,'testadmin','testadmin@example.invalid','admin')""")
    for user_id, token in [(1, RAW_USER), (2, RAW_STAFF), (3, RAW_ADMIN)]:
        db.execute("""INSERT INTO user_sessions (user_id,token_hash,expires_at)
            VALUES(?,?,datetime('now','+1 day'))""",
            (user_id, hashlib.sha256(token.encode()).hexdigest()))
    db.execute("""INSERT INTO pages (id,path,title,markdown,is_protected) VALUES
        (1,'Hardware/Video/Amd','Amd','',0),
        (2,'Protected','Protected','',1),
        (3,'Other','Other','',0),
        (4,'Hardware/Unità','Unità','',0)""")
    db.execute("""INSERT INTO page_revisions
        (page_id,revision_number,title,markdown,author_id,created_at)
        SELECT id,1,title,markdown,1,updated_at FROM pages""")
    db.commit()


def case(db, storage):
    first = png((255, 0, 0))
    second = png((0, 0, 255))

    public = expect(request(LIST), 200)
    assert "Nessun allegato presente" in text(public)
    assert 'type="file"' not in text(public)
    assert "Accedi" in text(public)
    assert LIST in text(expect(request(PAGE), 200))
    expect(request("/~allegati/NonEsiste"), 404)

    token = csrf_for(LIST, RAW_USER)
    staff_token = csrf_for(PROTECTED, RAW_STAFF)
    other_token = csrf_for("/~allegati/Other", RAW_USER)
    assert token != other_token
    assert 'type="file"' not in text(expect(request(PROTECTED, session=RAW_USER), 200))

    expect(upload(LIST, None, token, "picture.png", first), 401)
    expect(upload(LIST, RAW_USER, "x" * 64, "picture.png", first), 403)
    expect(upload(LIST, RAW_USER, other_token, "picture.png", first), 403)
    expect(upload(PROTECTED, RAW_USER, token, "picture.png", first), 403)
    expect(upload(LIST, RAW_USER, token, "picture.png", first, reverse=True), 403)
    expect(upload(LIST, RAW_USER, token, "bad name.png", first), 400)
    expect(upload(LIST, RAW_USER, token, "fake.png", b"not an image"), 400)
    expect(upload(LIST, RAW_USER, token, "picture.png", b""), 400)
    expect(upload(LIST, RAW_USER, token, "picture.png", b"x" * 1025), 413)
    expect(upload(LIST, RAW_USER, token, "picture.png", first, extra=True), 400)
    assert db.execute("SELECT COUNT(*) FROM attachments").fetchone() == (0,)
    assert not list(storage.iterdir())
    assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE revision_kind='attachment'").fetchone() == (0,)
    print("PASS: public list, authentication, scoped CSRF, protected page, invalid and oversized uploads")

    response = expect(upload(LIST, RAW_USER, token, "picture.png", first), 303)
    assert response[1]["Location"] == LIST + "?uploaded=1"
    assert response[1]["Cache-Control"] == "no-store"
    row = db.execute("""SELECT id,active_storage_key,active_uploaded_by,active_media_type
        FROM attachments WHERE owner_page_id=1 AND file_name='picture.png'""").fetchone()
    assert row is not None and row[2:] == (1, "image/png"), row
    aid, key = row[:2]
    url = f"/~media/{aid}/picture.png"
    assert (storage / key).read_bytes() == first
    assert db.execute("""SELECT revision_number,title,markdown,author_id,comment,revision_kind
        FROM page_revisions WHERE page_id=1 ORDER BY revision_number DESC LIMIT 1""").fetchone() == (
        2, "Amd", "", 1, "Aggiunto allegato: picture.png", "attachment")
    for path in ("/~storico" + PAGE, "/ModificheRecenti"):
        history = text(expect(request(path), 200))
        assert "Aggiunto allegato: picture.png" in history and "testuser" in history

    listed = text(expect(request(response[1]["Location"], session=RAW_USER), 200))
    assert "Immagine caricata" in listed and url in listed and key not in listed
    assert "png, jpeg, gif o webp massimo 1 KiB per file." in listed
    visitor = text(expect(request(LIST), 200))
    assert url in visitor and 'type="file"' not in visitor and key not in visitor
    assert expect(request(url), 200)[2] == first
    incomplete = expect(upload(LIST, RAW_USER, token, "picture.png", second), 409)
    assert "indice dei riferimenti non è completo" in text(incomplete)
    assert 'name="confirmation"' not in text(incomplete)
    assert expect(request(url), 200)[2] == first
    assert db.execute("SELECT COUNT(*) FROM attachment_trash").fetchone() == (0,)
    assert len(list(storage.iterdir())) == 1
    assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE page_id=1").fetchone() == (2,)
    print("PASS: actual upload, PRG, public URL, history and no accidental replacement")

    expect(upload(PROTECTED, RAW_STAFF, staff_token, "picture.png", second), 303)
    assert db.execute("SELECT active_uploaded_by FROM attachments WHERE owner_page_id=2").fetchone() == (2,)
    unicode_path = "/~allegati/Hardware/Unit%C3%A0"
    unicode_token = csrf_for(unicode_path, RAW_USER)
    response = expect(upload(unicode_path, RAW_USER, unicode_token, "another.png", first), 303)
    assert response[1]["Location"] == unicode_path + "?uploaded=1"
    print("PASS: staff on a protected page, Unicode page path and encoded redirect")

    # Editor shares the same permissions and publication handler via JSON.
    api_path = LIST + "?format=json"
    anonymous = api(request(api_path))
    assert not anonymous["can_upload"] and anonymous["csrf"] is None
    assert anonymous["attachments"][0]["url"] == url
    assert key not in json.dumps(anonymous)
    editor = api(request(api_path, session=RAW_USER))
    assert editor["can_upload"] and editor["csrf"] == token
    assert editor["max_upload_bytes"] == 1024
    protected = api(request(PROTECTED + "?format=json", session=RAW_USER))
    assert not protected["can_upload"] and protected["csrf"] is None
    assert api(request(PROTECTED + "?format=json", session=RAW_STAFF))["csrf"] == staff_token
    expect(upload(api_path, None, token, "editor.png", first), 401)
    for auth_token in ("x" * 64, other_token):
        assert api(upload(api_path, RAW_USER, auth_token, "editor.png", first), 403)["message"]
    assert api(upload(PROTECTED + "?format=json", RAW_USER, token, "editor.png", first), 403)["message"]
    assert api(upload(api_path, RAW_USER, token, "bad.png", b"bad"), 400)["message"]
    assert api(upload(api_path, RAW_USER, token, "picture.png", second), 409)["message"]
    assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE page_id=1").fetchone() == (2,)

    # Acquire the existing editor lease before uploading, then prove it can
    # still be consumed to save the draft. No reload or replacement is needed.
    editing = text(expect(request("/~modifica" + PAGE, session=RAW_USER), 200))
    assert 'id="image-dialog"' in editing and 'id="image-attachment"' in editing
    edit_csrf = re.search(r'data-csrf="([a-f0-9]{64})"', editing).group(1)
    payload = {"page_id": 1, "base_revision": 2, "csrf": edit_csrf}
    headers = {"Content-Type": "application/json"}
    lease = json.loads(expect(request("/~blocco/acquisisci", "POST",
        json.dumps(payload), headers, RAW_USER), 200)[2])
    published = api(upload(api_path, RAW_USER, token, "editor.png", second), 201)
    editor_url = published["url"]
    assert published["file_name"] == "editor.png"
    assert expect(request(editor_url), 200)[2] == second
    assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE page_id=1").fetchone() == (3,)
    assert db.execute("SELECT markdown FROM pages WHERE id=1").fetchone() == ("",)
    listed_json = api(request(api_path, session=RAW_USER))
    assert {item["url"] for item in listed_json["attachments"]} == {url, editor_url}
    assert key not in json.dumps(listed_json)
    new = text(expect(request("/~nuova", session=RAW_USER), 200))
    assert 'id="image-dialog"' in new and 'id="image-attachment"' not in new
    print("PASS: editor JSON listing, scoped CSRF, validation, upload, revision, and creation form")

    # Attachments are usable directly in BOTH markup forms with alignment/width.
    markdown = f'![Screenshot]({editor_url})\n\n<div align="center">\n  <img src="{editor_url}" width="400" class="img-shadow" alt="Schermata">\n</div>'
    payload.update(path=PAGE.lstrip("/"), token=lease["token"], markdown=markdown, comment="Inserita immagine")
    expect(request("/~modifica" + PAGE, "POST", json.dumps(payload), headers, RAW_USER), 200)
    assert db.execute("SELECT markdown FROM pages WHERE id=1").fetchone() == (markdown,)
    assert db.execute("SELECT revision_kind FROM page_revisions WHERE page_id=1 AND revision_number=4").fetchone() == ("content",)
    assert db.execute("SELECT COUNT(*) FROM page_edit_locks WHERE page_id=1").fetchone() == (0,)
    rendered = text(expect(request(PAGE), 200))
    assert rendered.count(f'src="{editor_url}"') == 2, rendered
    assert 'align="center"' in rendered and 'width="400"' in rendered
    assert 'alt="Screenshot"' in rendered and 'class="img-shadow"' in rendered
    assert 'alt="Schermata"' in rendered
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: open editor lease survives upload, save caches Markdown and HTML with optional shadow")

    # The current content, not the historical copies, drives reverse references.
    owner_refs = db.execute("""SELECT attachment_id,file_name FROM attachment_references
        WHERE page_id=1 ORDER BY attachment_id""").fetchall()
    editor_id = int(editor_url.split("/")[2])
    assert owner_refs == [(editor_id, "editor.png")], owner_refs
    partial = api(request(api_path))
    assert partial["reference_index_complete"] is False
    assert "indice dei riferimenti non è ancora completo" in text(expect(request(LIST), 200))
    assert "Nessun riferimento locale rilevato." not in text(expect(request(LIST), 200))

    # These three fixtures were created directly via SQL and have empty sources.
    # Seed their known-empty derived bundle to model a fully rebuilt test wiki.
    renderer_version = db.execute("SELECT render_version FROM pages WHERE id=1").fetchone()[0]
    assert renderer_version is not None and renderer_version > 1
    db.execute("""UPDATE pages SET html='',toc_html='',render_version=?
        WHERE id IN (2,3,4) AND markdown=''""", (renderer_version,))
    db.commit()

    guide = "/GuideCondivisa"
    created = {"path": guide[1:],
        "markdown": f'![Uno]({editor_url})\n\n<img src="{editor_url}?v=2">\n\n[File]({editor_url})\n\n![Missing](/~media/99999/missing.png)',
        "comment": "Usa allegato di Amd"}
    expect(request("/~nuova", "POST", json.dumps(created), headers, RAW_USER), 200)
    guide_id = db.execute("SELECT id FROM pages WHERE path=?", (guide[1:],)).fetchone()[0]
    rows = db.execute("""SELECT attachment_id,file_name FROM attachment_references
        WHERE page_id=? ORDER BY attachment_id""", (guide_id,)).fetchall()
    assert rows == [(editor_id, "editor.png"), (99999, "missing.png")], rows

    def usage():
        listing = api(request(api_path))
        assert listing["reference_index_complete"] is True
        item = next(f for f in listing["attachments"] if f["url"] == editor_url)
        return {(u["path"], u["this_page"]) for u in item["used_by"]}

    assert usage() == {(PAGE[1:], True), (guide[1:], False)}
    html = text(expect(request(LIST), 200))
    assert 'href="/GuideCondivisa"' in html and "(questa pagina)" in html
    assert "Nessun riferimento locale rilevato." in html  # the unused picture.png

    # Conflict shows all affected pages in the JSON (editor and enhanced
    # service page) and in the native HTML form without writing anything.
    def preview(name="editor.png", session=RAW_USER, csrf=token, data=first):
        conflict = api(upload(api_path, session, csrf, name, data), 409)
        assert conflict["code"] == "replacement_required"
        return conflict["replacement"]

    snapshot = preview()
    assert snapshot["file_name"] == "editor.png"
    assert {(u["path"], u["this_page"]) for u in snapshot["used_by"]} == usage()
    original_key = db.execute("SELECT active_storage_key FROM attachments WHERE id=?", (editor_id,)).fetchone()[0]
    assert original_key not in json.dumps(snapshot)
    native = text(expect(upload(LIST, RAW_USER, token, "editor.png", first), 409))
    assert re.search(r'name="confirmation" value="' + snapshot["token"] + '"', native)
    assert "Pagine interessate:" in native and "Sostituisci" in native
    assert "GuideCondivisa" in native and original_key not in native
    assert db.execute("SELECT COUNT(*) FROM attachment_trash").fetchone() == (0,)

    # Change current source, not historical snapshots; then restore revision 1.
    edit = text(expect(request("/~modifica" + guide, session=RAW_USER), 200))
    csrf = re.search(r'data-csrf="([a-f0-9]{64})"', edit).group(1)
    guard = {"page_id": guide_id, "base_revision": 1, "csrf": csrf}
    lease = json.loads(expect(request("/~blocco/acquisisci", "POST",
        json.dumps(guard), headers, RAW_USER), 200)[2])
    guard.update(token=lease["token"], markdown="Nessuna immagine", comment="Rimosso riferimento")
    expect(request("/~modifica" + guide, "POST", json.dumps(guard), headers, RAW_USER), 200)
    assert usage() == {(PAGE[1:], True)}
    assert db.execute("SELECT count(*) FROM attachment_references WHERE page_id=?", (guide_id,)).fetchone() == (0,)
    stale = api(upload(api_path, RAW_USER, token, "editor.png", first,
        confirmation=snapshot["token"]), 409)["replacement"]
    assert stale["token"] != snapshot["token"]
    assert [u["path"] for u in stale["used_by"]] == [PAGE[1:]]
    assert expect(request(editor_url), 200)[2] == second

    restore_path = "/~ripristina/1" + guide
    restore = text(expect(request(restore_path, session=RAW_USER), 200))
    csrf = re.search(r'name="csrf"\s+value="([a-f0-9]{64})"', restore).group(1)
    form = urlencode({"page_id": guide_id, "expected_revision": 2, "csrf": csrf, "comment": ""})
    expect(request(restore_path, "POST", form,
        {"Content-Type": "application/x-www-form-urlencoded"}, RAW_USER), 303)
    assert usage() == {(PAGE[1:], True), (guide[1:], False)}
    assert db.execute("SELECT count(*) FROM attachment_references WHERE page_id=?", (guide_id,)).fetchone() == (2,)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    print("PASS: verified usage list, incomplete index notice, create/edit/restore, deduplication and missing links")

    # A token from a different session, a different file or an obsolete
    # index is not sufficient. None of these attempts creates trash/revisions.
    current = preview()
    assert current["token"] != stale["token"]
    staff_owner_csrf = csrf_for(LIST, RAW_STAFF)
    mismatch = api(upload(api_path, RAW_STAFF, staff_owner_csrf, "editor.png", first,
        confirmation=current["token"]), 409)
    assert mismatch["replacement"]["token"] != current["token"]
    other = api(upload(api_path, RAW_USER, token, "picture.png", second,
        confirmation=current["token"]), 409)
    assert other["replacement"]["file_name"] == "picture.png" and other["replacement"]["used_by"] == []
    expect(upload(api_path, RAW_USER, token, "new.png", second,
        confirmation=current["token"]), 409)
    expect(upload(api_path, RAW_USER, token, "editor.png", first, confirmation="bad"), 400)
    db.execute("UPDATE pages SET render_version=? WHERE id=4", (renderer_version - 1,))
    db.commit()
    assert "indice dei riferimenti non è completo" in api(upload(api_path, RAW_USER, token, "editor.png", first,
        confirmation=current["token"]), 409)["message"]
    db.execute("UPDATE pages SET render_version=? WHERE id=4", (renderer_version,))
    db.commit()
    expect(upload(api_path, RAW_USER, token, "editor.png", b"invalid image",
        confirmation=current["token"]), 400)
    assert db.execute("SELECT COUNT(*) FROM attachment_trash").fetchone() == (0,)
    assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE page_id=1").fetchone() == (4,)

    # Confirm the current snapshot. Identical URL, new public bytes, old
    # physical blob kept, references and page text unchanged.
    replaced = api(upload(api_path, RAW_USER, token, "editor.png", first,
        confirmation=current["token"]), 201)
    assert replaced["url"] == editor_url and replaced["replaced"] is True
    assert expect(request(editor_url), 200)[2] == first
    assert (storage / original_key).read_bytes() == second
    assert db.execute("SELECT storage_key,trashed_by FROM attachment_trash WHERE attachment_id=?",
        (editor_id,)).fetchall() == [(original_key, 1)]
    assert usage() == {(PAGE[1:], True), (guide[1:], False)}
    assert db.execute("SELECT markdown FROM pages WHERE id=1").fetchone() == (markdown,)
    assert db.execute("""SELECT revision_number,comment,revision_kind FROM page_revisions
        WHERE page_id=1 ORDER BY revision_number DESC LIMIT 1""").fetchone() == (
        5, "Sostituito allegato: editor.png", "attachment")
    # Replay cannot overwrite again, even if the affected guides are identical.
    new_snapshot = api(upload(api_path, RAW_USER, token, "editor.png", second,
        confirmation=current["token"]), 409)["replacement"]
    assert new_snapshot["token"] != current["token"]
    assert db.execute("SELECT COUNT(*) FROM attachment_trash").fetchone() == (1,)
    assert expect(request(editor_url), 200)[2] == first

    # Native HTML explicit confirmation follows PRG and reports success.
    native_result = expect(upload(LIST, RAW_USER, token, "editor.png", second,
        confirmation=new_snapshot["token"]), 303)
    assert native_result[1]["Location"] == LIST + "?replaced=1"
    assert "Immagine sostituita" in text(expect(request(native_result[1]["Location"], session=RAW_USER), 200))
    assert expect(request(editor_url), 200)[2] == second
    assert db.execute("SELECT COUNT(*) FROM attachment_trash").fetchone() == (2,)
    assert usage() == {(PAGE[1:], True), (guide[1:], False)}
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: shared replacement confirmation, stale usage/file/session rejection, complete index, stable URL, trash and revision")

    # Reversible trash is private and distinct from the stable public URL.
    manage = "/~gestione-allegati" + PAGE
    trash_id, old_uploaded_at, old_author = db.execute(
        "SELECT id,uploaded_at,uploaded_by FROM attachment_trash WHERE storage_key=?", (original_key,)).fetchone()
    private_url = f"/~media-cestino/{trash_id}"
    authorized = text(expect(request(LIST, session=RAW_USER), 200))
    assert "Cestino (2)" in authorized and private_url in authorized and original_key not in authorized
    anonymous = text(expect(request(LIST), 200))
    assert private_url not in anonymous and "Cestino (2)" not in anonymous
    assert "trash_items" not in api(request(api_path, session=RAW_USER))
    expect(request(private_url), 404)
    old_image = expect(request(private_url, session=RAW_USER), 200)
    assert old_image[1]["Cache-Control"] == "no-store" and old_image[1]["X-Content-Type-Options"] == "nosniff"
    assert old_image[2] == second

    def confirm(action, target, session=RAW_USER, path=manage, status=200):
        response = expect(request(path + "?" + urlencode({"action": action, "id": target}), session=session), status)
        assert response[1]["Cache-Control"] == "no-store"
        html = text(response)
        match = re.search(r'name="confirmation"\s+value="([a-f0-9]{64})"', html)
        assert match, html[:1000]
        return match.group(1), html

    def manage_post(action, target, confirmation, session=RAW_USER, csrf=token, path=manage):
        return request(path, "POST", urlencode({"action": action,"id": target,
            "confirmation": confirmation,"csrf": csrf}),
            {"Content-Type": "application/x-www-form-urlencoded"}, session)

    def trash_count():
        return db.execute("SELECT COUNT(*) FROM attachment_trash WHERE attachment_id=?", (editor_id,)).fetchone()[0]

    expect(request(manage + f"?action=trash&id={editor_id}"), 401)
    guard, html = confirm("trash", editor_id)
    assert "Cestinare editor.png?" in html and "GuideCondivisa" in html
    assert "Hardware/Video/Amd" in html and original_key not in html
    assert expect(request(editor_url), 200)[2] == second  # GET never mutates
    expect(manage_post("trash", editor_id, guard, session=None), 401)
    expect(manage_post("trash", editor_id, guard, csrf="invalid"), 403)
    expect(manage_post("trash", editor_id, "bad"), 400)
    expect(manage_post("trash", editor_id, guard, path="/~gestione-allegati/Other", csrf=other_token), 409)
    expect(manage_post("trash", editor_id, guard, session=RAW_STAFF, csrf=staff_owner_csrf), 409)
    assert trash_count() == 2

    # A new current reference invalidates a previously displayed list.
    extra_guide = "/AltraGuidaCondivisa"
    expect(request("/~nuova", "POST", json.dumps({"path":extra_guide[1:],
        "markdown":f"![Immagine]({editor_url})","comment":"Nuovo utilizzo"}),
        headers, RAW_USER), 200)
    stale = text(expect(manage_post("trash", editor_id, guard), 409))
    assert "La conferma non è più valida" in stale and extra_guide[1:] in stale
    fresh = re.search(r'name="confirmation"\s+value="([a-f0-9]{64})"', stale).group(1)
    assert fresh != guard
    assert expect(request(editor_url), 200)[2] == second
    db.execute("UPDATE pages SET render_version=? WHERE id=4", (renderer_version - 1,))
    db.commit()
    assert "indice dei riferimenti non è completo" in text(expect(manage_post("trash", editor_id, fresh), 409))
    db.execute("UPDATE pages SET render_version=? WHERE id=4", (renderer_version,))
    db.commit()
    response = expect(manage_post("trash", editor_id, fresh), 303)
    assert response[1]["Location"] == LIST + "?trashed=1"
    assert "Immagine spostata nel cestino" in text(expect(request(response[1]["Location"], session=RAW_USER), 200))
    expect(request(editor_url), 404)
    assert all(f["url"] != editor_url for f in api(request(api_path))["attachments"])
    assert trash_count() == 3
    assert db.execute("SELECT count(*) FROM attachment_references WHERE attachment_id=?", (editor_id,)).fetchone() == (3,)
    assert db.execute("SELECT comment FROM page_revisions WHERE page_id=1 ORDER BY revision_number DESC LIMIT 1").fetchone() == ("Cestinato allegato: editor.png",)
    expect(manage_post("trash", editor_id, fresh), 409)

    # Restore with no active file. Original upload metadata and original URL
    # are restored; the private trash ID immediately stops resolving.
    guard, html = confirm("restore", trash_id)
    assert "Ripristinare editor.png?" in html and extra_guide[1:] in html
    response = expect(manage_post("restore", trash_id, guard), 303)
    assert response[1]["Location"] == LIST + "?restored=1"
    assert "Immagine ripristinata" in text(expect(request(response[1]["Location"], session=RAW_USER), 200))
    assert expect(request(editor_url), 200)[2] == second
    expect(request(private_url, session=RAW_USER), 404)
    assert db.execute("SELECT active_storage_key,active_uploaded_at,active_uploaded_by FROM attachments WHERE id=?",
        (editor_id,)).fetchone() == (original_key, old_uploaded_at, old_author)
    assert trash_count() == 2
    expect(manage_post("restore", trash_id, guard), 409)

    # Restore another old version while the original is active: swap, never
    # duplicate an active identity. Refuse missing physical files conservatively.
    red_id, red_key = next((tid, key) for tid, key in db.execute(
        "SELECT id,storage_key FROM attachment_trash WHERE attachment_id=?", (editor_id,)) if (storage / key).read_bytes() == first)
    guard, html = confirm("restore", red_id)
    assert "attualmente attiva sarà spostata nel cestino" in html
    missing_blob = storage / red_key
    temporary_blob = storage.parent / "temporary-test-blob"
    missing_blob.rename(temporary_blob)
    try:
        assert "file non è leggibile" in text(expect(manage_post("restore", red_id, guard), 409))
        assert expect(request(editor_url), 200)[2] == second
        assert trash_count() == 2
    finally:
        temporary_blob.rename(missing_blob)
    expect(manage_post("restore", red_id, guard), 303)
    assert expect(request(editor_url), 200)[2] == first
    assert trash_count() == 2
    assert db.execute("SELECT active_storage_key FROM attachments WHERE id=?", (editor_id,)).fetchone() == (red_key,)
    assert db.execute("SELECT count(*) FROM attachment_trash WHERE storage_key=?", (original_key,)).fetchone() == (1,)
    assert usage() == {(PAGE[1:], True), (guide[1:], False), (extra_guide[1:], False)}
    assert db.execute("SELECT markdown FROM pages WHERE id=1").fetchone() == (markdown,)
    assert db.execute("SELECT comment FROM page_revisions WHERE page_id=1 ORDER BY revision_number DESC LIMIT 1").fetchone() == ("Ripristinato allegato: editor.png",)

    # Protected owner: a standard user cannot see its trash or manage it.
    protected_id = db.execute("SELECT id FROM attachments WHERE owner_page_id=2").fetchone()[0]
    protected_manage = "/~gestione-allegati/Protected"
    expect(request(protected_manage + f"?action=trash&id={protected_id}", session=RAW_USER), 403)
    guard, _ = confirm("trash", protected_id, session=RAW_STAFF, path=protected_manage)
    expect(manage_post("trash", protected_id, guard, session=RAW_USER, path=protected_manage), 403)
    expect(manage_post("trash", protected_id, guard, session=RAW_STAFF, csrf=staff_token, path=protected_manage), 303)
    protected_trash_id = db.execute("SELECT id FROM attachment_trash WHERE attachment_id=?", (protected_id,)).fetchone()[0]
    protected_preview = f"/~media-cestino/{protected_trash_id}"
    expect(request(protected_preview, session=RAW_USER), 404)
    assert expect(request(protected_preview, session=RAW_STAFF), 200)[2] == second
    assert protected_preview not in text(expect(request(PROTECTED, session=RAW_USER), 200))
    assert protected_preview in text(expect(request(PROTECTED, session=RAW_STAFF), 200))
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: reversible trash, private previews, scoped permissions, stale confirmations, restore and swap, missing file, stable identity/revisions")

    # Permanent deletion is staff/admin-only; normal trash/restore remains
    # available to ordinary editors. Confirm only a specific discarded row.
    purge_id = db.execute("SELECT id FROM attachment_trash WHERE storage_key=?", (original_key,)).fetchone()[0]
    purge_url = manage + f"?action=purge&id={purge_id}"
    deleted_preview = f"/~media-cestino/{purge_id}"
    user_list = text(expect(request(LIST, session=RAW_USER), 200))
    staff_list = text(expect(request(LIST, session=RAW_STAFF), 200))
    assert "Elimina definitivamente" not in user_list and "Elimina definitivamente" in staff_list
    expect(request(purge_url), 401)
    expect(request(purge_url, session=RAW_USER), 403)
    admin_token = csrf_for(LIST, RAW_ADMIN)
    admin_preview, _ = confirm("purge", purge_id, session=RAW_ADMIN)
    purge_guard, html = confirm("purge", purge_id, session=RAW_STAFF)
    assert "irreversibile" in html and "immagine attiva" in html and extra_guide[1:] in html
    assert original_key not in html and (storage / original_key).read_bytes() == second
    assert admin_preview != purge_guard
    expect(manage_post("purge", purge_id, purge_guard, session=RAW_USER), 403)
    expect(manage_post("purge", purge_id, purge_guard, session=RAW_STAFF, csrf=token), 403)
    expect(manage_post("purge", purge_id, purge_guard, session=RAW_ADMIN, csrf=admin_token), 409)
    staff_restore, _ = confirm("restore", purge_id, session=RAW_STAFF)
    expect(manage_post("purge", purge_id, staff_restore, session=RAW_STAFF, csrf=staff_owner_csrf), 409)
    db.execute("UPDATE users SET role='user' WHERE id=2")
    db.commit()
    expect(manage_post("purge", purge_id, purge_guard, session=RAW_STAFF, csrf=staff_owner_csrf), 403)
    db.execute("UPDATE users SET role='staff' WHERE id=2")
    db.commit()
    assert trash_count() == 2 and (storage / original_key).is_file()
    before_active = db.execute("SELECT * FROM attachments WHERE id=?", (editor_id,)).fetchone()
    before_refs = db.execute("SELECT * FROM attachment_references ORDER BY page_id,attachment_id,file_name").fetchall()
    before_files = set(storage.iterdir())
    before_revisions = db.execute("SELECT count(*) FROM page_revisions WHERE page_id=1").fetchone()[0]

    response = expect(manage_post("purge", purge_id, purge_guard, session=RAW_STAFF, csrf=staff_owner_csrf), 303)
    assert response[1]["Location"] == LIST + "?purged=1"
    assert "File eliminato definitivamente" in text(expect(request(response[1]["Location"], session=RAW_STAFF), 200))
    assert trash_count() == 1 and not (storage / original_key).exists()
    assert set(storage.iterdir()) == before_files - {storage / original_key}
    assert db.execute("SELECT * FROM attachments WHERE id=?", (editor_id,)).fetchone() == before_active
    assert db.execute("SELECT * FROM attachment_references ORDER BY page_id,attachment_id,file_name").fetchall() == before_refs
    assert expect(request(editor_url), 200)[2] == first
    expect(request(deleted_preview, session=RAW_STAFF), 404)
    expect(manage_post("purge", purge_id, purge_guard, session=RAW_STAFF, csrf=staff_owner_csrf), 409)
    assert db.execute("SELECT count(*) FROM page_revisions WHERE page_id=1").fetchone() == (before_revisions + 1,)
    assert db.execute("SELECT author_id,comment FROM page_revisions WHERE page_id=1 ORDER BY revision_number DESC LIMIT 1").fetchone() == (
        2, "Eliminazione definitiva allegato: editor.png")
    print("PASS: staff-only purge deletes exactly one physical blob, stable active image, references and audit")

    # Model interruption/failure after the pending marker has committed. A
    # directory at the opaque path is not a regular file and cannot be purged.
    pending_id, pending_key = db.execute(
        "SELECT id,storage_key FROM attachment_trash WHERE attachment_id=?", (editor_id,)).fetchone()
    old_restore, _ = confirm("restore", pending_id)
    guard, _ = confirm("purge", pending_id, session=RAW_STAFF)
    pending_path = storage / pending_key
    temporary_blob = storage.parent / "temporary-purge-test-blob"
    pending_path.rename(temporary_blob)
    pending_path.mkdir()
    try:
        failed = text(expect(manage_post("purge", pending_id, guard, session=RAW_STAFF, csrf=staff_owner_csrf), 503))
        assert "Eliminazione in sospeso" in failed and "Completa eliminazione" in failed
        assert db.execute("SELECT purge_pending FROM attachment_trash WHERE id=?", (pending_id,)).fetchone() == (1,)
        assert "Eliminazione in sospeso" not in text(expect(request(LIST, session=RAW_USER), 200))
        expect(request(f"/~media-cestino/{pending_id}", session=RAW_STAFF), 404)
        expect(request(manage + f"?action=restore&id={pending_id}", session=RAW_USER), 409)
        expect(manage_post("restore", pending_id, old_restore), 409)
        expect(manage_post("purge", pending_id, guard, session=RAW_STAFF, csrf=staff_owner_csrf), 409)
        assert expect(request(editor_url), 200)[2] == first
        assert db.execute("SELECT count(*) FROM page_revisions WHERE page_id=1").fetchone() == (before_revisions + 2,)
    finally:
        pending_path.rmdir()
    # Leave the original path absent: model a crash just after unlink.
    # An admin completes the recorded decision without another revision.
    retry, html = confirm("purge", pending_id, session=RAW_ADMIN)
    assert "Completare l'eliminazione" in html and f"/~media-cestino/{pending_id}" not in html
    expect(manage_post("purge", pending_id, retry, session=RAW_ADMIN, csrf=admin_token), 303)
    assert trash_count() == 0 and not pending_path.exists()
    assert db.execute("SELECT count(*) FROM page_revisions WHERE page_id=1").fetchone() == (before_revisions + 2,)
    assert expect(request(editor_url), 200)[2] == first
    assert usage() == {(PAGE[1:], True), (guide[1:], False), (extra_guide[1:], False)}
    print("PASS: failed purge leaves a durable non-restorable marker; admin retry is idempotent including missing blob")

    # Purge the only discarded file of an inactive protected identity.
    # Keep the identity so a future same-name upload still uses the old URL.
    protected_key, protected_name = db.execute("""SELECT t.storage_key,a.file_name FROM attachment_trash t
        JOIN attachments a ON a.id=t.attachment_id WHERE t.id=?""", (protected_trash_id,)).fetchone()
    protected_admin_token = csrf_for(PROTECTED, RAW_ADMIN)
    admin_guard, html = confirm("purge", protected_trash_id, session=RAW_ADMIN, path=protected_manage)
    assert "Non c'è un'immagine attiva" in html
    expect(manage_post("purge", protected_trash_id, admin_guard, session=RAW_ADMIN,
        csrf=protected_admin_token, path=protected_manage), 303)
    assert not (storage / protected_key).exists()
    assert db.execute("SELECT id,active_storage_key FROM attachments WHERE id=?", (protected_id,)).fetchone() == (protected_id, None)
    expect(request(f"/~media/{protected_id}/{protected_name}"), 404)
    expect(upload(PROTECTED, RAW_STAFF, staff_token, protected_name, first), 303)
    assert expect(request(f"/~media/{protected_id}/{protected_name}"), 200)[2] == first
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: admin purge of an inactive identity, same-name reactivation with unchanged URL and database integrity")


def main(run_case=case):
    binary = PROJECT / "target/debug/dawiki"
    if not binary.is_file():
        raise SystemExit("Compila prima con cargo build --locked")
    with socket.socket() as sock:
        sock.settimeout(1)
        if sock.connect_ex(("127.0.0.1", 3000)) == 0:
            raise SystemExit("Ferma il server sulla porta 3000 prima del test")

    with tempfile.TemporaryDirectory(prefix="dawiki-attachments-http-") as directory:
        root = Path(directory)
        db_path = root / "test.db"
        db_path.touch()
        storage = root / "media"
        env = os.environ.copy()
        env.update(DATABASE_URL="sqlite://" + str(db_path),
                   ATTACHMENTS_DIR=str(storage), ATTACHMENTS_MAX_BYTES="1024")
        log_path = root / "server.log"
        with log_path.open("w+") as log:
            process = subprocess.Popen([str(binary)], cwd=PROJECT, env=env,
                                       stdout=log, stderr=subprocess.STDOUT)
            try:
                for _ in range(100):
                    if process.poll() is not None:
                        raise AssertionError("Il server di collaudo si è arrestato")
                    try:
                        response = request("/~media/999/absent.png")
                        if response[0] == 404 and response[1]["Cache-Control"] == "no-store":
                            break
                    except (OSError, http.client.HTTPException):
                        pass
                    time.sleep(.1)
                else:
                    raise AssertionError("Il server di collaudo non risponde")
                with closing(sqlite3.connect(db_path)) as db:
                    fixtures(db)
                    run_case(db, storage)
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
