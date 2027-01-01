"""Administrative maintenance settings through actual HTTP routes.
Build first; stop the normal server. Uses temporary DB/storage.
"""
import hashlib
import re

from attachments_http import main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN, PAGE, request, expect, text
from admin_panel_http import checked
from admin_site_moderation_http import form as moderation_form, apply as set_moderation
from page_lifecycle_http import editor_guard, post_form, post_json
from maintenance_http import closed, credentials, lease, MESSAGE

PATH = "/~admin/manutenzione"
DEFAULT = "Il wiki è temporaneamente indisponibile per interventi di manutenzione."
EDIT = "/~modifica"+PAGE


def form(session=RAW_ADMIN):
    body = text(checked(PATH, session))
    fields = {name: re.search(r'name="'+name+r'" value="([^"]+)"', body).group(1)
              for name in ("csrf","expected_version")}
    assert fields["csrf"] == hashlib.sha256(
        f"admin-maintenance:{fields['expected_version']}:{session}".encode()).hexdigest()
    return fields


def change(payload, status=303, session=RAW_ADMIN):
    response = expect(post_form(PATH, payload, session),status)
    assert response[1]["Cache-Control"] == "no-store"
    if status == 303:
        assert response[1]["Location"] == PATH
    return response


def case(db, _storage):
    def settings():
        return db.execute("""SELECT maintenance_enabled,maintenance_message,maintenance_version
                             FROM wiki_moderation_settings""").fetchone()

    def moderation():
        return db.execute("""SELECT emergency_level,public_registration_enabled,version,public_notice
                             FROM wiki_moderation_settings""").fetchone()

    def locks():
        return db.execute("SELECT user_id FROM page_edit_locks ORDER BY user_id").fetchall()

    def log():
        return db.execute("""SELECT actor_id,old_enabled,new_enabled,old_message,new_message,reason
                             FROM admin_maintenance_changes ORDER BY id""").fetchall()

    assert PATH in text(checked("/~admin"))
    assert "Sito operativo" in text(checked("/~admin"))
    assert "Sito operativo" in text(checked(PATH))
    assert DEFAULT in text(checked(PATH))
    assert settings() == (0,DEFAULT,0)
    for session, status in [(None,303),(RAW_USER,403),(RAW_STAFF,403),("f"*64,303)]:
        checked(PATH,session,status)

    # Real credential for the recovery admin (fixture only).
    expect(post_form("/~registrazione", dict(credentials("testpassword"),nickname="testpassword"),None),201)
    password_hash = db.execute("SELECT password_hash FROM users WHERE nickname='testpassword'").fetchone()[0]
    db.execute("UPDATE users SET password_hash=? WHERE id=3",(password_hash,))
    db.commit()

    first = dict(form(), enabled=1, message=MESSAGE.replace("\n","\r\n"), reason="Intervento")
    change(first,401,None)
    change(first,403,RAW_USER)
    change(first,403,RAW_STAFF)
    change(first,401,"f"*64)
    change(dict(first,csrf="invalid"),403)
    change(dict(first,csrf=moderation_form()["csrf"]),403)
    change(dict(first,enabled=2),400)
    change(dict(first,message=" \r\n "),400)
    change(dict(first,message="x"*2001),400)
    change(dict(first,message="🦀"*1001),400)
    change(dict(first,message="before\0after"),400)
    change(dict(first,reason="a"*251),400)
    change(dict(first,unexpected="bad"),400)
    assert settings() == (0,DEFAULT,0) and not log()
    change(dict(form(),enabled=0,message=DEFAULT,reason="solo motivazione"))
    assert settings() == (0,DEFAULT,0) and not log()
    print("PASS: admin-only access, CSRF separation, validation and no-op")

    # Different existing locks; audit failure must rollback activation and trigger.
    guard = editor_guard(EDIT,1,1,RAW_USER)
    user_lease = lease(guard,RAW_USER)
    lease(editor_guard("/~modifica/Protected",2,1,RAW_STAFF),RAW_STAFF)
    admin_guard = editor_guard("/~modifica/Other",3,1,RAW_ADMIN)
    admin_lease = lease(admin_guard,RAW_ADMIN)
    sessions = db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall()
    initial_moderation = moderation()
    revision_count = db.execute("SELECT COUNT(*) FROM page_revisions").fetchone()[0]
    assert locks() == [(1,),(2,),(3,)]
    db.execute("""CREATE TRIGGER fail_maintenance BEFORE INSERT ON admin_maintenance_changes
        BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
    db.commit()
    change(first,500)
    assert settings() == (0,DEFAULT,0) and not log() and locks() == [(1,),(2,),(3,)]
    db.execute("DROP TRIGGER fail_maintenance")
    db.commit()

    stale = dict(first)
    change(first)
    assert settings() == (1,MESSAGE,1) and locks() == [(3,)]
    assert moderation() == initial_moderation
    assert db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall() == sessions
    assert db.execute("SELECT COUNT(*) FROM page_revisions").fetchone()[0] == revision_count
    assert log() == [(3,0,1,DEFAULT,MESSAGE,"Intervento")]
    change(stale,409)
    for session in (None,RAW_USER,RAW_STAFF):
        closed(request(PATH,session=session))
        closed(post_form(PATH,first,session))
        closed(request(PAGE,session=session))
    assert "Manutenzione attiva" in text(checked("/~admin"))
    active = checked(PATH)
    assert 'value="1" checked' in text(active) and MESSAGE in text(active)
    assert b"<b>test</b>" not in active[2]
    wiki = expect(request(PAGE,session=RAW_ADMIN),200)
    assert "Manutenzione attiva." in text(wiki) and PATH in text(wiki)
    assert "Manutenzione attivata" in text(checked("/~admin/registro"))
    assert "Messaggio di manutenzione modificato" in text(checked("/~admin/registro"))
    assert b"<b>test</b>" not in checked("/~admin/registro")[2]
    closed(request("/~login"),show_login=True)
    recovery = expect(post_form("/~login",credentials("testadmin"),None),303)
    other_admin_session = re.search(r"dawiki_session=([a-f0-9]{64})",recovery[1]["Set-Cookie"]).group(1)
    assert "Manutenzione attiva" in text(checked(PATH,other_admin_session))
    # A token belonging to the other live session cannot be reused.
    change(dict(form(),enabled=0,message=MESSAGE),403,other_admin_session)
    print("PASS: audited activation, rollback, private admin banner, public page, recovery session and cross-session CSRF")

    newer = "Nuovo messaggio\nSeconda riga."
    change(dict(form(other_admin_session),enabled=1,message=newer,reason="Aggiornamento"),session=other_admin_session)
    assert settings() == (1,newer,2) and locks() == [(3,)]
    response = expect(request(PAGE),503)
    assert newer in text(response) and MESSAGE not in text(response)
    assert log()[-1] == (3,1,1,MESSAGE,newer,"Aggiornamento")
    # Admin can change antispam while maintenance is active. Only that explicit
    # change updates its independent version; it is applied upon reopening.
    set_moderation(2,1,"Forum")
    assert moderation() == (2,1,1,"Forum")
    assert settings() == (1,newer,2)
    assert "La manutenzione prevale" in text(checked("/~admin/moderazione"))
    wiki = expect(request(PAGE,session=RAW_ADMIN),200)
    assert "Manutenzione attiva." in text(wiki) and "Modalità provvisoria." not in text(wiki)
    expect(request("/~registrazione",session=RAW_ADMIN),403)
    change(dict(form(other_admin_session),enabled=0,message=newer),session=other_admin_session)
    assert settings() == (0,newer,3) and moderation() == (2,1,1,"Forum")
    assert log()[-1] == (3,1,0,newer,newer,None)
    assert "Manutenzione disattivata" in text(checked("/~admin/registro"))
    assert "Livello: 0 → 2" in text(checked("/~admin/registro"))
    for session in (None,RAW_USER,RAW_STAFF):
        expect(request(PAGE, session=session),200)
    assert "Manutenzione attiva." not in text(expect(request(PAGE,session=RAW_ADMIN),200))
    assert "Modalità provvisoria." in text(expect(request(PAGE,session=RAW_USER),200))
    expect(request("/~nuova",session=RAW_USER),403)
    expect(request("/~nuova",session=RAW_STAFF),200)
    expect(request("/~registrazione"),403)
    expect(post_json("/~modifica/Other",dict(admin_guard,token=admin_lease,markdown="Admin edit"),RAW_ADMIN),200)

    set_moderation(0,1)
    expect(request("/~registrazione"),200)
    expect(post_json(EDIT,dict(guard,token=user_lease,markdown="stale"),RAW_USER),409)
    change(dict(form(),enabled=0,message=newer))
    assert len(log()) == 3 and settings() == (0,newer,3)
    change(stale,409)
    assert "Sito operativo" in text(checked(PATH))
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: message-only change, independent antispam, reopening, stale forms and combined audit")


if __name__ == "__main__":
    run_with_server(case)
