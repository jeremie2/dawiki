"""Real individual sanctions, session revocation and write guards.
Build first; normal server stopped. Uses the isolated HTTP test harness.
"""
import hashlib
import json
import re
from attachments_http import (
    main as run_with_server, PAGE, LIST, RAW_USER, RAW_STAFF, RAW_ADMIN,
    request, expect, text, csrf_for, upload, png,
)
from page_lifecycle_http import post_form, post_json, editor_guard

USERS = "/~admin/utenti"
LOG = "/~admin/registro"
EDIT = "/~modifica" + PAGE
ACQUIRE = "/~blocco/acquisisci"


def token(target, version):
    return hashlib.sha256(f"admin-moderation:{target}:{version}:{RAW_ADMIN}".encode()).hexdigest()


def form(target=1):
    page = text(expect(request(f"{USERS}/{target}", session=RAW_ADMIN), 200))
    match = re.search(r'<form method="post" action="/~admin/utenti/\d+/moderazione">(.*?)</form>', page, re.S)
    assert match, "Missing sanction form"
    fields = {name: re.search(r'name="' + name + r'" value="([^"]+)"', match.group(1)).group(1)
              for name in ("csrf", "expected_version")}
    assert fields["csrf"] == token(target, fields["expected_version"])
    return dict(fields, days=1, reason="")


def sanction(target, payload, expected, session=RAW_ADMIN):
    result = expect(post_form(f"{USERS}/{target}/moderazione", payload, session), expected)
    assert result[1]["Cache-Control"] == "no-store"
    return result


def case(db, storage):
    def state(id):
        return db.execute("SELECT moderation_state,suspended_until,moderation_version FROM users WHERE id=?", (id,)).fetchone()

    def sessions(id):
        return db.execute("SELECT COUNT(*) FROM user_sessions WHERE user_id=?", (id,)).fetchone()[0]

    def count():
        return db.execute("SELECT COUNT(*) FROM admin_moderation_changes").fetchone()[0]

    assert "/moderazione" not in text(expect(request(USERS+"/3", session=RAW_ADMIN), 200))
    db.execute("INSERT INTO users(id,nickname,email,role) VALUES(4,'otheradmin','other@example.invalid','admin')")
    db.execute("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(1,'extra-session','2099-01-01 00:00:00')")
    db.commit()

    first = form()
    block = dict(first, action="block", reason="Spam <b>test</b>")
    sanction(1, block, 401, None)
    sanction(1, block, 403, RAW_USER)
    sanction(1, block, 403, RAW_STAFF)
    sanction(1, dict(block, csrf="bad"), 403)
    sanction(2, block, 403)
    sanction(3, dict(block, csrf=token(3, 0)), 403)
    sanction(4, dict(block, csrf=token(4, 0)), 403)
    sanction(999, dict(block, csrf=token(999, 0)), 404)
    sanction(1, dict(first, action="suspend", days=0), 400)
    sanction(1, dict(first, action="suspend", days=366), 400)
    sanction(1, dict(block, reason="x"*251), 400)
    sanction(1, dict(block, reason="prima\ndopo"), 400)
    sanction(1, dict(first, action="reinstate"), 409)
    assert state(1) == ("active", None, 0) and sessions(1) == 2 and count() == 0

    # Existing editor and attachment forms must not allow activity after sanction.
    guard = editor_guard(EDIT, 1, 1, RAW_USER)
    lease = json.loads(expect(post_json(ACQUIRE, guard, RAW_USER), 200)[2])["token"]
    upload_token = csrf_for(LIST, RAW_USER)
    assert db.execute("SELECT user_id FROM page_edit_locks WHERE page_id=1").fetchone() == (1,)

    db.execute("""CREATE TRIGGER fail_sanction BEFORE INSERT ON admin_moderation_changes
        BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
    db.commit()
    sanction(1, block, 500)
    assert state(1) == ("active", None, 0) and sessions(1) == 2 and count() == 0
    assert db.execute("SELECT user_id FROM page_edit_locks WHERE page_id=1").fetchone() == (1,)
    db.execute("DROP TRIGGER fail_sanction")
    db.commit()

    sanction(1, block, 303)
    assert state(1) == ("blocked", None, 1) and sessions(1) == 0 and count() == 1
    assert db.execute("SELECT COUNT(*) FROM page_edit_locks WHERE user_id=1").fetchone() == (0,)
    expect(request(PAGE, session=RAW_USER), 200)
    expect(request("/~profilo", session=RAW_USER), 303)
    expect(request(EDIT, session=RAW_USER), 303)
    expect(post_json(ACQUIRE, guard, RAW_USER), 401)
    expect(post_json("/~blocco/rinnova", dict(guard, token=lease), RAW_USER), 401)
    expect(post_json(EDIT, dict(guard, token=lease, markdown="spam"), RAW_USER), 401)
    expect(post_json("/~nuova", {"path":"SpamPage","markdown":"spam"}, RAW_USER), 401)
    expect(upload(LIST, RAW_USER, upload_token, "spam.png", png((1,2,3))), 401)
    assert not list(storage.iterdir())
    assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE page_id=1").fetchone() == (1,)
    staff_guard = editor_guard(EDIT, 1, 1, RAW_STAFF)
    staff_lease = json.loads(expect(post_json(ACQUIRE, staff_guard, RAW_STAFF), 200)[2])["token"]
    expect(post_json("/~blocco/rilascia", dict(staff_guard, token=staff_lease), RAW_STAFF), 204)
    page = text(expect(request(USERS+"/1", session=RAW_ADMIN), 200))
    assert "Bloccato" in page and "Revoca provvedimento" in page
    log = expect(request(LOG, session=RAW_ADMIN), 200)
    assert "Spam <b>test</b>" in text(log) and b"Spam <b>test</b>" not in log[2]
    assert "Blocco a tempo indeterminato" in text(log)
    sanction(1, dict(form(), action="reinstate"), 303)
    assert state(1) == ("active",None,2) and sessions(1) == 0
    sanction(1, block, 409)  # ABA: active -> blocked -> active.
    expect(post_json("/~nuova", {"path":"OldSession","markdown":"spam"}, RAW_USER), 401)
    print("PASS: admin/CSRF/version/validation, atomic rollback, revoked sessions and editor locks, public reads and stale form")

    # Staff can be sanctioned as well, including from protected page actions.
    sanction(2, dict(form(2), action="block"), 303)
    assert state(2) == ("blocked",None,1) and sessions(2) == 0
    expect(request("/~archivio-allegati", session=RAW_STAFF), 303)
    expect(post_form("/~redirect", {"source_path":"Spam","target_path":"Other","csrf":"bad"}, RAW_STAFF), 401)
    expect(request(LOG, session=RAW_ADMIN), 200)

    # Real local credentials: denial only after password verification; expiry
    # allows a new login automatically, never revives old revoked cookies.
    email = "moderation@example.invalid"
    password = "test-password-12345"
    expect(post_form("/~registrazione", {"nickname":"moderationtest","email":email,"password":password}, None), 201)
    uid = db.execute("SELECT id FROM users WHERE email=?", (email,)).fetchone()[0]

    def login(expected, secret=password):
        return expect(post_form("/~login", {"email":email,"password":secret}, None), expected)

    session = login(303)[1]["Set-Cookie"].split(";",1)[0].split("=",1)[1]
    expect(request("/~profilo", session=session), 200)
    sanction(uid, dict(form(uid), action="suspend", days=1), 303)
    assert state(uid)[0] == "suspended" and state(uid)[1] > db.execute("SELECT CURRENT_TIMESTAMP").fetchone()[0]
    # The UTC deadline is one day, not one hour, after the intervention.
    seconds = db.execute("""SELECT unixepoch(new_suspended_until)-unixepoch(created_at)
        FROM admin_moderation_changes WHERE target_id=? ORDER BY id DESC LIMIT 1""", (uid,)).fetchone()[0]
    assert 86390 <= seconds <= 86400, seconds
    last_login = db.execute("SELECT last_login_at FROM users WHERE id=?", (uid,)).fetchone()
    assert sessions(uid) == 0 and "sospeso" in text(login(403))
    assert "sospeso" not in text(login(400, "wrong-password"))
    assert db.execute("SELECT last_login_at FROM users WHERE id=?", (uid,)).fetchone() == last_login
    expect(request("/~profilo", session=session), 303)
    # Simulate the passing of time; no scheduler or cleanup required.
    db.execute("UPDATE users SET suspended_until=datetime('now','-1 second') WHERE id=?", (uid,))
    db.commit()
    replacement = login(303)[1]["Set-Cookie"].split(";",1)[0].split("=",1)[1]
    assert replacement != session and sessions(uid) == 1
    assert state(uid)[0] == "suspended"
    expect(request("/~profilo", session=session), 303)
    expect(request("/~profilo", session=replacement), 200)
    expect(post_json("/~nuova", {"path":"AfterExpiry","markdown":"Contributo"}, replacement), 200)
    sanction(uid, dict(form(uid), action="block"), 303)
    assert "bloccato" in text(login(403))
    assert sessions(uid) == 0
    sanction(uid, dict(form(uid), action="reinstate"), 303)
    login(303)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: ordinary and staff sanctions, verified credentials, expiration, reinstatement and new login")


if __name__ == "__main__":
    run_with_server(case)
