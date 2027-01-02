"""Step 1 content visibility through real HTTP routes. Build first; stop normal server."""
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
from page_lifecycle_http import editor_guard, post_form, post_json, restore_csrf

PATH = "/~visibilita"+PAGE
EDIT = "/~modifica"+PAGE
OTHER = "/~visibilita/Other"


def form(path=PATH, session=RAW_STAFF):
    body = text(expect(request(path,session=session),200))
    fields = {name: re.search(r'name="'+name+r'" value="([^"]+)"',body).group(1)
              for name in ("csrf","page_id","expected_version","hidden")}
    assert fields["csrf"] == hashlib.sha256(
        f"page-visibility:{fields['page_id']}:{fields['expected_version']}:{session}".encode()).hexdigest()
    return fields


def change(payload, status=303, session=RAW_STAFF, path=PATH):
    response = expect(post_form(path,payload,session),status)
    assert response[1]["Cache-Control"] == "no-store"
    if status == 303:
        assert response[1]["Location"] == path.removeprefix("/~visibilita")
    return response


def case(db, storage):
    def state(id=1):
        return db.execute("SELECT is_hidden,effective_write_restricted,visibility_version FROM pages WHERE id=?",(id,)).fetchone()

    def audit():
        return db.execute("""SELECT actor_id,page_id,page_path,old_hidden,new_hidden,reason
                             FROM page_visibility_changes ORDER BY id""").fetchall()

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
        # Step 1 is accessible only by direct URL during local testing.
        assert PATH not in wiki
        assert PATH not in text(expect(request("/~storico"+PAGE,session=session),200))
        assert PATH not in text(expect(request("/~ricerca",session=session),200))
        assert "Collaudo Step 1" in text(expect(request(PATH,session=session),200))
    first = dict(form(),reason="Test <b>nota</b>")
    assert first["hidden"] == "1"
    change(first,401,None)
    change(first,403,RAW_USER)
    change(first,401,"f"*64)
    change(first,403,RAW_ADMIN) # token bound to staff's exact session
    from page_protection_http import form as protection_form
    change(dict(first,csrf=protection_form()["csrf"]),403)
    change(dict(first,csrf="invalid"),403)
    change(dict(first,hidden=2),400)
    change(dict(first,reason="a"*251),400)
    change(dict(first,reason="first\nsecond"),400)
    change(dict(first,unexpected="bad"),400)
    change(dict(first,hidden=0),409)
    change(first,409,path=OTHER)
    assert state() == (0,0,0) and not audit()
    print("PASS: no premature menu, read-only confirmation, staff/admin visibility authorization, scoped CSRF and input validation")

    # The same action can hide a page with a live ordinary editor, without
    # altering its page content, revision count, child or other leases.
    expect(post_json("/~nuova",{"path":PAGE[1:]+"/Child","markdown":"Child"},RAW_USER),200)
    attachment_token = csrf_for(LIST,RAW_USER)
    data = png((12,34,56))
    expect(upload(LIST,RAW_USER,attachment_token,"public.png",data),303)
    aid = db.execute("SELECT id FROM attachments WHERE owner_page_id=1").fetchone()[0]
    media = f"/~media/{aid}/public.png"
    expect(post_json("/~nuova", {"path":"SharedVisibility","markdown":f"![Public]({media})"}, RAW_USER),200)
    restore_path = "/~ripristina/1"+PAGE
    restore = {"page_id":1,"expected_revision":2,"csrf":restore_csrf(restore_path, RAW_USER)}
    user_guard = editor_guard(EDIT,1,2,RAW_USER)
    user_lease = lease(user_guard,RAW_USER)
    staff_guard = editor_guard("/~modifica/Other",3,1,RAW_STAFF)
    staff_lease = lease(staff_guard,RAW_STAFF)
    before_pages = snapshot()
    before_revisions = db.execute("SELECT * FROM page_revisions ORDER BY id").fetchall()
    before_sessions = db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall()
    assert locks() == [(1,1),(3,2)]
    db.execute("""CREATE TRIGGER fail_visibility BEFORE INSERT ON page_visibility_changes
        BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
    db.commit()
    change(first,500)
    assert state() == (0,0,0) and locks() == [(1,1),(3,2)] and not audit()
    db.execute("DROP TRIGGER fail_visibility")
    db.commit()

    change(first)
    assert state() == (1,1,1)
    assert locks() == [(3,2)]
    assert audit() == [(2,1,PAGE[1:],0,1,"Test <b>nota</b>")]
    assert snapshot() == before_pages
    assert db.execute("SELECT * FROM page_revisions ORDER BY id").fetchall() == before_revisions
    assert db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall() == before_sessions
    assert db.execute("SELECT is_hidden FROM pages WHERE path=?",(PAGE[1:]+"/Child",)).fetchone() == (0,)
    change(first,409)
    # No read-side claim is made in Step 1. Only active attachments
    # are deliberately required to remain public after Step 2.
    for session in (None,RAW_USER,RAW_STAFF,RAW_ADMIN):
        assert expect(request(media,session=session),200)[2] == data
        assert media in text(expect(request(LIST,session=session),200))
    assert media in text(expect(request("/SharedVisibility"),200))
    expect(request(restore_path,session=RAW_USER),403)
    expect(post_form(restore_path,restore,RAW_USER),403)
    expect(post_json("/~blocco/acquisisci",user_guard,RAW_USER),409)
    expect(request(EDIT,session=RAW_USER),403)
    expect(request(EDIT,session=RAW_STAFF),200)
    expect(post_json("/~blocco/rinnova",dict(user_guard,token=user_lease),RAW_USER),409)
    expect(post_json(EDIT,dict(user_guard,token=user_lease,markdown="blocked"),RAW_USER),409)
    expect(upload(LIST,RAW_USER,attachment_token,"blocked.png",png((1,2,3))),403)
    assert len(list(storage.iterdir())) == 1
    expect(request("/~modifica"+PAGE+"/Child",session=RAW_USER),200)
    log = checked("/~admin/registro")
    assert "Contenuto nascosto" in text(log) and PAGE[1:] in text(log) and "teststaff" in text(log)
    assert "Test <b>nota</b>" in text(log) and b"<b>nota</b>" not in log[2]
    print("PASS: atomic visibility and rollback, stale editor and upload, preserved revisions, public active media and child ACL")

    # Staff lease remains valid when another privileged actor toggles its ACL.
    change(form(OTHER,RAW_ADMIN),session=RAW_ADMIN,path=OTHER)
    assert state(3) == (1,1,1) and locks() == [(3,2)]
    expect(post_json("/~blocco/rinnova",dict(staff_guard,token=staff_lease),RAW_STAFF),200)
    change(form(OTHER,RAW_ADMIN),session=RAW_ADMIN,path=OTHER)
    assert state(3) == (0,0,2) and locks() == [(3,2)]
    expect(post_json("/~blocco/rinnova",dict(staff_guard,token=staff_lease),RAW_STAFF),200)

    change(form(PATH,RAW_ADMIN),session=RAW_ADMIN)
    assert state() == (0,0,2)
    change(first,409) # ABA: cannot reapply the old "hide" confirmation
    assert state() == (0,0,2)
    expect(post_json(EDIT,dict(user_guard,token=user_lease,markdown="stale"),RAW_USER),409)
    expect(request(EDIT,session=RAW_USER),200)
    assert "Contenuto reso visibile" in text(checked("/~admin/registro"))
    # Hiding/showing an already protected page does not alter its ACL.
    protected_path = "/~visibilita/Protected"
    change(form(protected_path),path=protected_path)
    assert db.execute("SELECT is_protected,protection_version,is_hidden FROM pages WHERE id=2").fetchone() == (1,0,1)
    change(form(protected_path),path=protected_path)
    assert db.execute("SELECT is_protected,protection_version,is_hidden FROM pages WHERE id=2").fetchone() == (1,0,0)
    expect(request("/~modifica/Protected",session=RAW_USER),403)
    # A trashed page is still restricted, even if its independent visibility is off.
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
    print("PASS: retained staff lease, showing again, ABA, trash independence")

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
    unicode_path = "/~visibilita/Hardware/Unit%C3%A0"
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
