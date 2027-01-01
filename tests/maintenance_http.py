"""Step 1: real router, sessions, old forms and media in an isolated wiki.

Build first (cargo build --locked), stop the ordinary server.
Direct SQL switches maintenance ONLY in this disposable fixture. Step 2
will provide the audited, versioned administrative form.
"""
import json
import re

from attachments_http import (
    main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN,
    PAGE, LIST, request, expect, text, csrf_for, upload, png,
)
from page_lifecycle_http import editor_guard, post_form, post_json

LOGIN = "/~login"
PASSWORD = "password-di-prova-12345"
MESSAGE = "Intervento temporaneo <b>test</b>\nTorneremo presto."


def closed(response, show_login=False):
    expect(response, 503)
    assert response[1]["Cache-Control"] == "no-store"
    assert "Wiki in manutenzione" in text(response)
    assert MESSAGE in text(response)
    assert b"<b>test</b>" not in response[2]
    assert ("name=\"password\"" in text(response)) == show_login
    assert response[1].get("Set-Cookie") is None
    return response


def credentials(name, password=PASSWORD):
    return {"email": name+"@example.invalid", "password": password}


def lease(guard, session):
    return json.loads(expect(post_json("/~blocco/acquisisci", guard, session), 200)[2])["token"]


def case(db, storage):
    expect(post_form("/~registrazione", dict(credentials("testpassword"), nickname="testpassword"), None), 201)
    # Use the real Argon2 hash produced by registration for fixture accounts.
    stored = db.execute("SELECT password_hash FROM users WHERE nickname='testpassword'").fetchone()[0]
    db.execute("UPDATE users SET password_hash=? WHERE id IN (1,2,3)", (stored,))
    db.execute("UPDATE users SET is_trusted=1 WHERE id=1")
    db.commit()

    upload_token = csrf_for(LIST, RAW_USER)
    data = png((2, 4, 6))
    expect(upload(LIST, RAW_USER, upload_token, "maintenance.png", data), 303)
    aid = db.execute("SELECT id FROM attachments WHERE file_name='maintenance.png'").fetchone()[0]
    media = f"/~media/{aid}/maintenance.png"
    assert expect(request(media), 200)[2] == data
    assert expect(request("/static/favicon.png"), 200)[2]
    latest = db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=1").fetchone()[0]
    guard = editor_guard("/~modifica"+PAGE, 1, latest, RAW_USER)
    user_lease = lease(guard, RAW_USER)
    staff_guard = editor_guard("/~modifica/Protected", 2, 1, RAW_STAFF)
    lease(staff_guard, RAW_STAFF)
    admin_guard = editor_guard("/~modifica/Other", 3, 1, RAW_ADMIN)
    admin_lease = lease(admin_guard, RAW_ADMIN)

    sessions = db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall()
    revision_count = db.execute("SELECT COUNT(*) FROM page_revisions").fetchone()[0]
    files = sorted(storage.iterdir())
    before = db.execute("SELECT id,last_login_at FROM users ORDER BY id").fetchall()
    db.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=1,maintenance_message=?", (MESSAGE,))
    db.commit()
    assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(3,)]
    for session in (None, RAW_USER, RAW_STAFF, "f"*64):
        for path in ("/", PAGE, "/ModificheRecenti", "/~ricerca", "/~categorie",
                     "/~storico"+PAGE, "/~sorgente"+PAGE, "/~revisione/1"+PAGE,
                     "/~profilo", "/~admin", "/~registrazione", "/~modifica"+PAGE,
                     LIST+"?format=json", "/~archivio-allegati", media,
                     "/~media-cestino/999", "/static/favicon.png", "/NonEsiste"):
            closed(request(path, session=session))
        closed(request(LOGIN, session=session), show_login=True)
        head = expect(request(media, method="HEAD", session=session), 503)
        assert not head[2] and head[1]["Cache-Control"] == "no-store"
    for path in ("/~login/", "/~login/anything", "/%7Elogin"):
        closed(request(path))
    closed(request(PAGE, method="PUT"))
    closed(post_json("/~nuova", {"path":"LatePage", "markdown":"blocked"}, RAW_USER))
    closed(post_json("/~modifica"+PAGE, dict(guard, token=user_lease, markdown="blocked"), RAW_USER))
    closed(post_json("/~blocco/rinnova", dict(guard, token=user_lease), RAW_USER))
    closed(upload(LIST, RAW_USER, upload_token, "blocked.png", data))
    closed(post_form("/~redirect", {}, RAW_STAFF))
    closed(post_form("/~logout", {}, RAW_USER))
    closed(post_form("/~registrazione", dict(credentials("lateuser"), nickname="lateuser"), None))
    for user in ("testuser", "teststaff", "unknown"):
        closed(post_form(LOGIN, credentials(user), None), show_login=True)
    closed(post_form(LOGIN, credentials("testadmin", "wrong-password"), None), show_login=True)
    closed(post_form(LOGIN, {}, None), show_login=True)
    assert db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall() == sessions
    assert db.execute("SELECT id,last_login_at FROM users ORDER BY id").fetchall() == before
    assert db.execute("SELECT COUNT(*) FROM page_revisions").fetchone()[0] == revision_count
    assert sorted(storage.iterdir()) == files
    assert db.execute("SELECT COUNT(*) FROM users WHERE nickname='lateuser'").fetchone() == (0,)
    print("PASS: visitor/staff/trusted/invalid session, direct GET/HEAD/POST, media, old forms and registration")

    # Recovery is possible from a clean browser without an initial cookie.
    login = expect(post_form(LOGIN, credentials("testadmin"), None), 303)
    assert login[1]["Cache-Control"] == "no-store"
    recovery = re.search(r"dawiki_session=([a-f0-9]{64})", login[1]["Set-Cookie"]).group(1)
    for path in (PAGE, "/~profilo", "/~admin", "/~admin/moderazione", "/static/favicon.png"):
        result = expect(request(path, session=recovery), 200)
        assert result[1]["Cache-Control"] == "no-store"
    assert expect(request(media, session=recovery), 200)[2] == data
    expect(post_json("/~modifica/Other", dict(admin_guard, token=admin_lease, markdown="Admin edit"), RAW_ADMIN), 200)
    expect(post_json("/~nuova", {"path":"AdminPage", "markdown":"Admin maintenance"}, recovery), 200)
    admin_token = csrf_for("/~allegati/AdminPage", recovery)
    expect(upload("/~allegati/AdminPage", recovery, admin_token, "admin.png", data), 303)
    expect(request("/~registrazione", session=recovery), 403)
    expect(post_form("/~registrazione", dict(credentials("adminregister"), nickname="adminregister"), recovery), 403)
    print("PASS: recovery admin login, panel, asset reads, preserved admin lock and actual contributions")

    # Maintenance overlays rather than modifies antispam settings.
    for level in range(4):
        for preference in (0,1):
            db.execute("UPDATE wiki_moderation_settings SET emergency_level=?,public_registration_enabled=?",
                       (level, preference))
            db.commit()
            closed(request(PAGE, session=RAW_STAFF))
            closed(post_form(LOGIN, credentials("testuser"), None), show_login=True)
            expect(request(PAGE, session=recovery), 200)
            db.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=0")
            db.commit()
            expect(request(PAGE, session=RAW_USER), 200)
            expect(request("/~profilo", session=RAW_STAFF), 200)
            expect(request("/~registrazione"), 200 if level == 0 and preference else 403)
            expect(request("/~nuova", session=RAW_USER), 200 if level in (0,1) else 403)
            expect(request("/~nuova", session=RAW_STAFF), 200 if level in (0,1,2) else 403)
            assert db.execute("SELECT emergency_level,public_registration_enabled FROM wiki_moderation_settings").fetchone() == (level,preference)
            db.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=1")
            db.commit()
    db.execute("UPDATE wiki_moderation_settings SET maintenance_enabled=0,emergency_level=0,public_registration_enabled=1")
    db.commit()
    expect(post_json("/~modifica"+PAGE, dict(guard, token=user_lease, markdown="stale"), RAW_USER), 409)
    expect(post_json("/~nuova", {"path":"ReopenedPage", "markdown":"Wiki open again"}, RAW_USER), 200)
    expect(post_form("/~registrazione", dict(credentials("reopened"), nickname="reopened"), None), 201)
    assert expect(request(media), 200)[2] == data
    assert db.execute("SELECT maintenance_message FROM wiki_moderation_settings").fetchone() == (MESSAGE,)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: independent antispam preferences, old sessions restored, stale lock not restored, integrity")


if __name__ == "__main__":
    run_with_server(case)
