"""Global moderation through real HTTP routes. Build first; stop normal server."""
import hashlib
import json
import re

from attachments_http import (
    main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN,
    PAGE, LIST, request, expect, text, csrf_for, upload, png,
)
from admin_panel_http import checked
from admin_moderation_http import form as sanction_form, sanction
from page_lifecycle_http import editor_guard, post_form, post_json

SETTINGS = "/~admin/moderazione"
REGISTRATION = "/~registrazione"
EDIT = "/~modifica" + PAGE
ACQUIRE = "/~blocco/acquisisci"


def form():
    page = text(checked(SETTINGS))
    fields = {name: re.search(r'name="' + name + r'" value="([^"]+)"', page).group(1)
              for name in ("csrf", "expected_version")}
    expected = hashlib.sha256(f"admin-site-moderation:{fields['expected_version']}:{RAW_ADMIN}".encode()).hexdigest()
    assert fields["csrf"] == expected
    return fields


def change(payload, status=303, session=RAW_ADMIN):
    result = expect(post_form(SETTINGS, payload, session), status)
    assert result[1]["Cache-Control"] == "no-store"
    if status == 303:
        assert result[1]["Location"] == SETTINGS
    return result


def apply(level, registration=1, notice="", reason=""):
    return change(dict(form(), emergency_level=level, registration=registration,
                       public_notice=notice, reason=reason))


def case(db, storage):
    def settings():
        return db.execute("SELECT emergency_level,public_registration_enabled,version,public_notice FROM wiki_moderation_settings").fetchone()

    def log_count():
        return db.execute("SELECT COUNT(*) FROM admin_site_moderation_changes").fetchone()[0]

    def contribute(path, session, status=200):
        expect(post_json("/~nuova", {"path":path,"markdown":"Test di moderazione"}, session), status)

    def register(nickname, status):
        return expect(post_form(REGISTRATION, {"nickname":nickname,"email":nickname+"@example.invalid",
                                               "password":"password-di-prova-12345"}, None), status)

    def login(nickname, status=303):
        response = expect(post_form("/~login", {"email":nickname+"@example.invalid",
                                               "password":"password-di-prova-12345"}, None), status)
        if status == 303:
            return re.search(r"dawiki_session=([a-f0-9]{64})", response[1]["Set-Cookie"]).group(1)

    for session, status in [(None,303),(RAW_USER,403),(RAW_STAFF,403),("f"*64,303)]:
        checked(SETTINGS,session,status)
    assert SETTINGS in text(checked("/~admin"))
    assert settings() == (0,1,0,"")
    first = dict(form(), emergency_level=1, registration=1, public_notice="Contattare il forum <b>test</b>", reason="emergenza")
    change(first,401,None)
    change(first,403,RAW_USER)
    change(first,403,RAW_STAFF)
    change(dict(first,csrf="bad"),403)
    change(dict(first,emergency_level=4),400)
    change(dict(first,registration=2),400)
    change(dict(first,public_notice="x"*501),400)
    change(dict(first,public_notice="linea\nseconda"),400)
    change(dict(first,reason="x"*251),400)
    assert settings() == (0,1,0,"") and log_count() == 0

    # A true local account can authenticate even during an emergency.
    assert 'name="password"' in text(expect(request(REGISTRATION),200))
    register("fidato",201)
    uid = db.execute("SELECT id FROM users WHERE nickname='fidato'").fetchone()[0]
    db.execute("UPDATE users SET is_trusted=1 WHERE id=?", (uid,))
    db.commit()
    trusted = login("fidato")
    guard = editor_guard(EDIT,1,1,RAW_USER)
    lease = json.loads(expect(post_json(ACQUIRE,guard,RAW_USER),200)[2])["token"]
    token = csrf_for(LIST,RAW_USER)
    staff_guard = editor_guard("/~modifica/Protected",2,1,RAW_STAFF)
    staff_lease = json.loads(expect(post_json(ACQUIRE,staff_guard,RAW_STAFF),200)[2])["token"]
    assert db.execute("SELECT user_id FROM page_edit_locks ORDER BY user_id").fetchall() == [(1,),(2,)]

    # An audit failure cannot leave the gate changed or release leases.
    db.execute("""CREATE TRIGGER fail_site BEFORE INSERT ON admin_site_moderation_changes
        BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
    db.commit()
    change(first,500)
    assert settings() == (0,1,0,"") and log_count() == 0
    assert db.execute("SELECT user_id FROM page_edit_locks ORDER BY user_id").fetchall() == [(1,),(2,)]
    db.execute("DROP TRIGGER fail_site")
    db.commit()

    change(first)
    assert settings() == (1,1,1,first["public_notice"])
    assert db.execute("SELECT user_id FROM page_edit_locks").fetchall() == [(2,)]
    change(first,409)
    banner = expect(request(PAGE,session=RAW_USER),200)
    assert "Modalità provvisoria." in text(banner) and "sola lettura" in text(banner)
    assert 'Contributi riservati agli utenti "fidati", allo staff e agli amministratori.' in text(banner)
    assert "Le registrazioni pubbliche sono chiuse." in text(banner)
    assert 'site-moderation-notice' in text(banner)
    assert first["public_notice"] in text(banner) and b"<b>test</b>" not in banner[2]
    assert 'href="/~nuova"' not in text(banner) and f'href="{EDIT}"' not in text(banner)
    visitor = text(expect(request(PAGE),200))
    assert '<a href="/~registrazione">Registrazioni chiuse</a>' in visitor
    assert "Registrazione su richiesta" not in visitor
    assert "sola lettura" not in text(expect(request(PAGE,session=trusted),200))
    expect(request("/~profilo",session=RAW_USER),200)
    expect(request(EDIT,session=RAW_USER),403)
    expect(request("/~nuova",session=RAW_USER),403)
    expect(post_json(ACQUIRE,guard,RAW_USER),403)
    expect(post_json("/~blocco/rinnova",dict(guard,token=lease),RAW_USER),403)
    expect(post_json(EDIT,dict(guard,token=lease,markdown="spam"),RAW_USER),403)
    contribute("OrdinaryDenied",RAW_USER,403)
    expect(upload(LIST,RAW_USER,token,"spam.png",png((1,2,3))),403)
    assert not list(storage.iterdir())
    assert 'type="file"' not in text(expect(request(LIST,session=RAW_USER),200))
    closed = expect(request(REGISTRATION),403)
    assert 'name="password"' not in text(closed)
    assert "<h2>Registrazioni chiuse</h2>" in text(closed)
    assert "https://forum.ubuntu-it.org/viewforum.php?f=46" in text(closed)
    assert closed[1]["Cache-Control"] == "no-store"
    register("blockedregistration",403)
    assert db.execute("SELECT COUNT(*) FROM users WHERE nickname='blockedregistration'").fetchone() == (0,)
    contribute("TrustedAllowed",trusted)
    expect(request("/~modifica/Protected",session=trusted),403)
    expect(post_json("/~blocco/rinnova",dict(staff_guard,token=staff_lease),RAW_STAFF),200)
    print("PASS: emergency 1, selective lease removal, stale form and upload denial, real registration gate, trusted not staff")

    apply(2,notice="Staff only")
    assert "Contributi riservati allo staff e agli amministratori." in text(expect(request(PAGE),200))
    contribute("TrustedDenied",trusted,403)
    contribute("StaffAllowed",RAW_STAFF)
    expect(request("/~profilo",session=trusted),200)
    apply(3,notice="Admin only")
    assert "Contributi riservati agli amministratori." in text(expect(request(PAGE),200))
    assert db.execute("SELECT COUNT(*) FROM page_edit_locks").fetchone() == (0,)
    expect(request("/~modifica/Protected",session=RAW_STAFF),403)
    expect(request("/~gestione-categorie",session=RAW_STAFF),403)
    expect(request("/~redirect",session=RAW_STAFF),403)
    expect(request("/~archivio-allegati",session=RAW_STAFF),200)
    contribute("StaffDenied",RAW_STAFF,403)
    contribute("AdminAllowed",RAW_ADMIN)
    # Real verified local login succeeds but yields a read-only account.
    later = login("fidato")
    expect(request("/~profilo",session=later),200)
    contribute("TrustedStillDenied",later,403)
    # Individual sanctions remain stronger than any emergency allowance.
    sanction(uid,dict(sanction_form(uid),action="suspend",days=1),303)
    login("fidato",403)
    expect(request("/~profilo",session=later),303)
    print("PASS: emergency levels 2 and 3, admin access, read-only login, individual sanction precedence")

    apply(3,0,"Chiedere sul forum")
    apply(0,0,"Chiedere sul forum")
    assert settings()[:2] == (0,0)
    assert "Modalità provvisoria" not in text(expect(request(PAGE,session=RAW_USER),200))
    visitor = text(expect(request(PAGE),200))
    assert '<a href="/~registrazione">Registrazione su richiesta</a>' in visitor
    assert "Registrazioni chiuse" not in visitor
    closed = text(expect(request(REGISTRATION),403))
    assert "<h2>Registrazione su richiesta</h2>" in closed
    assert "Chiedere sul forum" in closed
    assert "https://forum.ubuntu-it.org/viewforum.php?f=46" in closed
    assert 'name="password"' not in closed
    register("manualgate",403)
    contribute("OrdinaryAgain",RAW_USER)
    contribute("StaffAgain",RAW_STAFF)
    apply(0,1)
    assert '<a href="/~registrazione">Registrati</a>' in text(expect(request(PAGE),200))
    register("reopened",201)
    assert settings() == (0,1,6,"")
    count = log_count()
    apply(0,1)
    assert log_count() == count == 6 and settings()[2] == 6
    change(first,409)  # ABA to ordinary settings doesn't make the old form valid.
    audit = checked("/~admin/registro")
    assert "Livello: 0 → 1" in text(audit) and "Wiki" in text(audit)
    assert "Registrazioni in modalità ordinaria" in text(audit) and "Avviso pubblico" in text(audit)
    assert b"<b>test</b>" not in audit[2]
    db.execute("UPDATE users SET role='staff' WHERE id=3")
    db.commit()
    change(first,403)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: ordinary operation restoration, independent registration preference, audit, no-op and stale forms, demotion and integrity")


if __name__ == "__main__":
    run_with_server(case)
