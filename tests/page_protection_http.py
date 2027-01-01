"""Protection and unprotection through real HTTP routes. Build first; stop normal server."""
import hashlib
import re

from attachments_http import (
    main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN,
    PAGE, LIST, request, expect, text, csrf_for, upload, png,
)
from admin_panel_http import checked
from admin_site_moderation_http import apply as set_moderation
from admin_maintenance_http import form as maintenance_form, change as maintenance_change
from maintenance_http import closed, lease, MESSAGE
from page_lifecycle_http import editor_guard, post_form, post_json

PATH = "/~protezione"+PAGE
EDIT = "/~modifica"+PAGE
OTHER = "/~protezione/Other"


def form(path=PATH, session=RAW_STAFF):
    body = text(expect(request(path,session=session),200))
    fields = {name: re.search(r'name="'+name+r'" value="([^"]+)"',body).group(1)
              for name in ("csrf","page_id","expected_version","protected")}
    assert fields["csrf"] == hashlib.sha256(
        f"page-protection:{fields['page_id']}:{fields['expected_version']}:{session}".encode()).hexdigest()
    return fields


def change(payload, status=303, session=RAW_STAFF, path=PATH):
    response = expect(post_form(path,payload,session),status)
    assert response[1]["Cache-Control"] == "no-store"
    if status == 303:
        assert response[1]["Location"] == path.removeprefix("/~protezione")
    return response


def case(db, storage):
    def state(id=1):
        return db.execute("SELECT is_protected,write_restricted,protection_version FROM pages WHERE id=?",(id,)).fetchone()

    def audit():
        return db.execute("""SELECT actor_id,page_id,page_path,old_protected,new_protected,reason
                             FROM page_protection_changes ORDER BY id""").fetchall()

    def locks():
        return db.execute("SELECT page_id,user_id FROM page_edit_locks ORDER BY page_id").fetchall()

    def snapshot():
        return db.execute("""SELECT id,path,title,markdown,html,toc_html,render_version,updated_at,trashed_at,trash_reason
                             FROM pages ORDER BY id""").fetchall()

    db.execute("UPDATE users SET is_trusted=1 WHERE id=1")
    db.commit()
    assert state() == (0,0,0)
    for session, status in [(None,303),(RAW_USER,403),("f"*64,303)]:
        result = expect(request(PATH,session=session),status)
        assert result[1]["Cache-Control"] == "no-store"
        assert PATH not in text(expect(request(PAGE,session=session),200))
    for session in (RAW_STAFF,RAW_ADMIN):
        wiki = text(expect(request(PAGE,session=session),200))
        assert f'href="{PATH}">Proteggi pagina</a>' in wiki
        assert f'href="{PATH}">Proteggi pagina</a>' in text(expect(request("/~storico"+PAGE,session=session),200))
        assert f'href="{PATH}">Proteggi pagina</a>' not in text(expect(request("/~ricerca",session=session),200))
        expect(request(PATH,session=session),200)
    first = dict(form(),reason="Test <b>nota</b>")
    assert first["protected"] == "1"
    change(first,401,None)
    change(first,403,RAW_USER)
    change(first,401,"f"*64)
    change(first,403,RAW_ADMIN) # token bound to staff's exact session
    change(dict(first,csrf="invalid"),403)
    change(dict(first,protected=2),400)
    change(dict(first,reason="a"*251),400)
    change(dict(first,reason="first\nsecond"),400)
    change(dict(first,unexpected="bad"),400)
    change(dict(first,protected=0),409)
    change(first,409,path=OTHER)
    assert state() == (0,0,0) and not audit()
    print("PASS: menus, read-only confirmation, staff/admin authorization, scoped CSRF and input validation")

    # The same action can protect a page with a live ordinary editor, without
    # altering its page content, revision count, child or other leases.
    expect(post_json("/~nuova",{"path":PAGE[1:]+"/Child","markdown":"Child"},RAW_USER),200)
    user_guard = editor_guard(EDIT,1,1,RAW_USER)
    user_lease = lease(user_guard,RAW_USER)
    staff_guard = editor_guard("/~modifica/Other",3,1,RAW_STAFF)
    staff_lease = lease(staff_guard,RAW_STAFF)
    attachment_token = csrf_for(LIST,RAW_USER)
    before_pages = snapshot()
    before_revisions = db.execute("SELECT * FROM page_revisions ORDER BY id").fetchall()
    before_sessions = db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall()
    assert locks() == [(1,1),(3,2)]
    db.execute("""CREATE TRIGGER fail_protection BEFORE INSERT ON page_protection_changes
        BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
    db.commit()
    change(first,500)
    assert state() == (0,0,0) and locks() == [(1,1),(3,2)] and not audit()
    db.execute("DROP TRIGGER fail_protection")
    db.commit()

    change(first)
    assert state() == (1,1,1)
    assert locks() == [(3,2)]
    assert audit() == [(2,1,PAGE[1:],0,1,"Test <b>nota</b>")]
    assert snapshot() == before_pages
    assert db.execute("SELECT * FROM page_revisions ORDER BY id").fetchall() == before_revisions
    assert db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall() == before_sessions
    assert db.execute("SELECT is_protected FROM pages WHERE path=?",(PAGE[1:]+"/Child",)).fetchone() == (0,)
    change(first,409)
    for session in (None,RAW_USER,RAW_STAFF,RAW_ADMIN):
        wiki = text(expect(request(PAGE,session=session),200))
        assert "Pagina protetta" in wiki
        if session in (RAW_STAFF,RAW_ADMIN):
            assert f'href="{PATH}">Sblocca pagina</a>' in wiki
        else:
            assert f'href="{PATH}"' not in wiki
    expect(request(EDIT,session=RAW_USER),403)
    expect(request(EDIT,session=RAW_STAFF),200)
    expect(post_json("/~blocco/rinnova",dict(user_guard,token=user_lease),RAW_USER),409)
    expect(post_json(EDIT,dict(user_guard,token=user_lease,markdown="blocked"),RAW_USER),409)
    expect(upload(LIST,RAW_USER,attachment_token,"blocked.png",png((1,2,3))),403)
    assert not list(storage.iterdir())
    expect(request("/~modifica"+PAGE+"/Child",session=RAW_USER),200)
    log = checked("/~admin/registro")
    assert "Pagina protetta" in text(log) and PAGE[1:] in text(log) and "teststaff" in text(log)
    assert "Test <b>nota</b>" in text(log) and b"<b>nota</b>" not in log[2]
    print("PASS: atomic protection and rollback, stale editor and upload, preserved revisions, public read and child ACL")

    # Staff lease remains valid when another privileged actor toggles its ACL.
    change(form(OTHER,RAW_ADMIN),session=RAW_ADMIN,path=OTHER)
    assert state(3) == (1,1,1) and locks() == [(3,2)]
    expect(post_json("/~blocco/rinnova",dict(staff_guard,token=staff_lease),RAW_STAFF),200)
    change(form(OTHER,RAW_ADMIN),session=RAW_ADMIN,path=OTHER)
    assert state(3) == (0,0,2) and locks() == [(3,2)]
    expect(post_json("/~blocco/rinnova",dict(staff_guard,token=staff_lease),RAW_STAFF),200)

    change(form(PATH,RAW_ADMIN),session=RAW_ADMIN)
    assert state() == (0,0,2)
    change(first,409) # ABA: cannot reapply the old "protect" confirmation
    assert state() == (0,0,2)
    expect(post_json(EDIT,dict(user_guard,token=user_lease,markdown="stale"),RAW_USER),409)
    expect(request(EDIT,session=RAW_USER),200)
    assert "Pagina sbloccata" in text(checked("/~admin/registro"))
    # A trashed page is still restricted, even if its independent ACL is off.
    db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP,trashed_by=3 WHERE id=1")
    db.commit()
    assert state() == (0,1,2)
    assert "nel cestino" in text(expect(request(PATH,session=RAW_STAFF),200))
    change(form())
    assert state() == (1,1,3)
    change(form())
    assert state() == (0,1,4)
    expect(request(EDIT,session=RAW_USER),403)
    db.execute("UPDATE pages SET trashed_at=NULL,trashed_by=NULL WHERE id=1")
    db.commit()
    assert state() == (0,0,4)
    print("PASS: retained staff lease, unprotection, ABA, trash independence")

    # Antispam is checked under the existing contribution guard; maintenance
    # blocks staff at the global router while an admin remains fully operative.
    stale = form()
    for level in (1,2):
        set_moderation(level)
        expect(request(PATH,session=RAW_STAFF),200)
        expect(request(PATH,session=RAW_USER),403)
    set_moderation(3)
    expect(request(PATH,session=RAW_STAFF),403)
    change(stale,403)
    assert PATH not in text(expect(request(PAGE,session=RAW_STAFF),200))
    expect(request(PATH,session=RAW_ADMIN),200)
    set_moderation(0)
    db.execute("UPDATE users SET role='user' WHERE id=2")
    db.commit()
    change(stale,403)
    db.execute("UPDATE users SET role='staff' WHERE id=2")
    db.commit()
    maintenance_change(dict(maintenance_form(),enabled=1,message=MESSAGE))
    closed(request(PATH,session=RAW_STAFF))
    closed(post_form(PATH,stale,RAW_STAFF))
    unicode_path = "/~protezione/Hardware/Unit%C3%A0"
    change(form(unicode_path,RAW_ADMIN),session=RAW_ADMIN,path=unicode_path)
    assert state(4) == (1,1,1)
    maintenance_change(dict(maintenance_form(),enabled=0,message=MESSAGE))
    expect(request(PATH,session=RAW_STAFF),200)
    expect(request("/~modifica/Hardware/Unit%C3%A0",session=RAW_USER),403)

    # Audit is independent of page lifetime.
    db.execute("DELETE FROM pages WHERE id=4")
    db.commit()
    log = text(checked("/~admin/registro"))
    assert "Hardware/Unità (pagina eliminata)" in log
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: antispam, demotion, maintenance, Unicode redirect, retained audit after deletion and integrity")


if __name__ == "__main__":
    run_with_server(case)
