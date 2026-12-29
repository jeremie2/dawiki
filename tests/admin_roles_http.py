"""Real role changes, audit log and access checks. Build first; stop normal server."""
import hashlib
import re
from attachments_http import main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN, expect, request, text
from page_lifecycle_http import post_form
from admin_panel_http import checked, USERS

LOG = "/~admin/registro"
TARGET = USERS + "/1"
ROLE = TARGET + "/ruolo"


def form_token(target=1, old="user"):
    return hashlib.sha256(f"admin-role:{target}:{old}:{RAW_ADMIN}".encode()).hexdigest()


def role_form(target=1):
    body = text(checked(f"{USERS}/{target}"))
    fields = {name: re.search(r'name="' + name + r'" value="([^"]+)"', body).group(1)
              for name in ("csrf", "expected_role", "new_role")}
    return dict(fields, reason="")


def post(payload, status, session=RAW_ADMIN, url=ROLE):
    response = expect(post_form(url, payload, session), status)
    assert response[1]["Cache-Control"] == "no-store"
    return response


def case(db, _storage):
    def current():
        return db.execute("SELECT role FROM users WHERE id=1").fetchone()[0]

    def count():
        return db.execute("SELECT COUNT(*) FROM admin_role_changes").fetchone()[0]

    for session, status in ((None, 303), (RAW_USER, 403), (RAW_STAFF, 403)):
        checked(LOG, session, status)
    assert "Nessun intervento" in text(checked(LOG))
    assert LOG in text(checked("/~admin"))
    assert "Promuovi a staff" in text(checked(TARGET))
    assert "Retrocedi a utente" in text(checked(USERS + "/2"))
    assert 'name="csrf"' not in text(checked(USERS + "/3"))
    db.execute("INSERT INTO users(id,nickname,email,role) VALUES(4,'otheradmin','other@example.invalid','admin')")
    db.commit()
    assert 'name="csrf"' not in text(checked(USERS + "/4"))
    promote = role_form()
    assert promote["csrf"] == form_token()
    post(promote,401,None)
    post(promote,403,RAW_USER)
    post(promote,403,RAW_STAFF)
    post(dict(promote, csrf="bad"),403)
    post(dict(promote, new_role="admin"),403)
    post(dict(promote, new_role="user"),403)
    post(promote,403,url=USERS + "/2/ruolo")
    post(dict(promote,csrf=form_token(3)),403,url=USERS + "/3/ruolo")
    post(dict(promote,csrf=form_token(4)),403,url=USERS + "/4/ruolo")
    post(dict(promote,csrf=form_token(999)),404,url=USERS + "/999/ruolo")
    post(dict(promote, reason="x"*251),400)
    post(dict(promote, reason="linea\nseconda"),400)
    assert current() == "user" and count() == 0
    expect(request("/~modifica/Protected",session=RAW_USER),403)
    print("PASS: excluded roles, CSRF, invalid and stale targets, admin protection and reason validation")

    # A failing log insert must not leave the privilege promotion committed.
    db.execute("""CREATE TRIGGER fail_log BEFORE INSERT ON admin_role_changes
        BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
    db.commit()
    post(promote,500)
    assert current() == "user" and count() == 0
    db.execute("DROP TRIGGER fail_log")
    db.commit()

    response = post(dict(promote,reason="  Prova <b>staff</b>  "),303)
    assert response[1]["Location"] == TARGET
    assert current() == "staff" and count() == 1
    assert "Retrocedi a utente" in text(checked(TARGET))
    assert "Ruolo: <strong>staff</strong>" in text(expect(request("/~profilo",session=RAW_USER),200))
    expect(request("/~modifica/Protected",session=RAW_USER),200)
    post(promote,409)
    assert count() == 1
    log = checked(LOG)
    assert "Promozione: Utente → Staff" in text(log)
    assert "Prova <b>staff</b>" in text(log) and b"Prova <b>staff</b>" not in log[2]
    assert db.execute("SELECT actor_id,target_id,old_role,new_role,reason FROM admin_role_changes").fetchone() == (
        3,1,"user","staff","Prova <b>staff</b>")
    demote = role_form()
    post(demote,303)
    assert current() == "user" and count() == 2
    expect(request("/~modifica/Protected",session=RAW_USER),403)
    assert db.execute("SELECT reason FROM admin_role_changes ORDER BY id DESC LIMIT 1").fetchone() == (None,)
    assert "Retrocessione: Staff → Utente" in text(checked(LOG))
    print("PASS: atomic rollback, promotion/demotion, existing session role, stale form and escaped audit reason")

    db.executemany("""INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role,created_at)
        VALUES(3,1,'user','staff','2090-01-01 00:00:00')""", [() for _ in range(51)])
    db.commit()
    assert "Interventi 1–50 di 53" in text(checked(LOG))
    assert "Interventi 51–53 di 53" in text(checked(LOG + "?page=2"))
    checked(LOG+"?page=3",status=404)
    db.execute("UPDATE users SET role='staff' WHERE id=3")
    db.commit()
    post(promote,403)
    checked(LOG,RAW_ADMIN,403)
    db.execute("UPDATE users SET role='admin' WHERE id=3")
    db.execute("UPDATE user_sessions SET expires_at='2000-01-01 00:00:00' WHERE user_id=3")
    db.commit()
    post(promote,401)
    checked(LOG,RAW_ADMIN,303)
    assert current() == "user" and count() == 53
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert not db.execute("PRAGMA foreign_key_check").fetchall()
    print("PASS: pagination, revoked admin and expired session")


if __name__ == "__main__":
    run_with_server(case)
