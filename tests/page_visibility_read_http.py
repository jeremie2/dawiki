"""Read-side visibility through real HTTP routes. Build first; stop normal server."""
from urllib.parse import urlencode

from attachments_http import (
    main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN,
    PAGE, LIST, request, expect, text, csrf_for, upload, png, api,
)
from admin_panel_http import checked
from admin_site_moderation_http import apply as set_moderation
from admin_maintenance_http import form as maintenance_form, change as maintenance_change
from maintenance_http import closed, lease, MESSAGE
from page_lifecycle_http import editor_guard, confirmation, post_json, post_form
from page_visibility_http import form, change, PATH
from search_http import links

OLD = "HiddenPreviousMarkdownA71"
CURRENT = "HiddenCurrentMarkdownB82"
HEADING = "HiddenHeadingC93"
OLD_TITLE = "HiddenPreviousTitleD04"
USER_COMMENT = "HiddenUserCommentE15"
STAFF_COMMENT = "HiddenStaffCommentF26"
MISSING = "HiddenMissingImageG37.png"
FORUM_TOPIC = "619284"
TRASH_REASON = "HiddenTrashReasonH48"
HTML_MARKER = "HiddenCacheHtmlI59"
TOC_MARKER = "HiddenCacheTocJ60"
PUBLIC_TITLE = "Newsletter in preparazione"
PLACEHOLDER = "Contenuto temporaneamente riservato"
PRIVATE = (OLD,CURRENT,HEADING,OLD_TITLE,USER_COMMENT,STAFF_COMMENT,MISSING,
           "viewtopic.php?t="+FORUM_TOPIC,TRASH_REASON,HTML_MARKER,TOC_MARKER)
HISTORY = "/~storico"+PAGE
SOURCE = "/~sorgente"+PAGE
EDIT = "/~modifica"+PAGE
CHANGES = "/ModificheRecenti"


def html(path, session=None, status=200):
    response = expect(request(path,session=session),status)
    assert response[1]["Cache-Control"] == "no-store", path
    return text(response)


def no_secrets(body):
    for marker in PRIVATE:
        assert marker not in body, marker


def result(session=None, **params):
    return links(html("/~ricerca?"+urlencode(params),session))


def edit(db, session, markdown, title, comment, metadata=None):
    revision = db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=1").fetchone()[0]
    guard = editor_guard(EDIT,1,revision,session)
    token = lease(guard,session)
    payload = dict(guard,token=token,markdown=markdown,custom_title=title,comment=comment)
    if metadata is not None:
        payload["metadata"] = metadata
    expect(post_json(EDIT,payload,session),200)
    return db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=1").fetchone()[0]


def case(db, storage):
    db.execute("UPDATE users SET is_trusted=1 WHERE id=1")
    category = db.execute("SELECT id FROM categories WHERE name='Hardware'").fetchone()[0]
    db.commit()

    # Real owned and foreign assets, shared by a public child. The missing
    # reference is text from the hidden page, not an actual public attachment.
    data = png((7,13,29))
    expect(upload(LIST,RAW_USER,csrf_for(LIST,RAW_USER),"public.png",data),303)
    media_id = db.execute("SELECT id FROM attachments WHERE owner_page_id=1").fetchone()[0]
    media = f"/~media/{media_id}/public.png"
    other_list = "/~allegati/Other"
    expect(upload(other_list,RAW_USER,csrf_for(other_list,RAW_USER),"foreign.png",data),303)
    foreign_id = db.execute("SELECT id FROM attachments WHERE owner_page_id=3").fetchone()[0]
    foreign = f"/~media/{foreign_id}/foreign.png"
    child = PAGE+"/Child"
    expect(post_json("/~nuova",{"path":child[1:],"markdown":f"ChildPublicMarker ![Public]({media})",
                               "comment":"PublicChildComment"},RAW_USER),200)
    meta = {"versions":["24.04"],"forum_url":f"https://forum.ubuntu-it.org/viewtopic.php?t={FORUM_TOPIC}",
            "category_ids":[category]}
    old_rev = edit(db,RAW_USER,OLD,OLD_TITLE,USER_COMMENT,meta)
    current_rev = edit(db,RAW_STAFF,
        f"# {HEADING}\n\n{CURRENT}\n\n## Other heading\n\n![Public]({media})\n\n"
        f"![Foreign]({foreign})\n\n![Missing](/~media/999999/{MISSING})",
        PUBLIC_TITLE,STAFF_COMMENT,meta)
    revision = f"/~revisione/{old_rev}"+PAGE
    diff = f"/~diff{PAGE}?old={old_rev}&new={current_rev}"
    db.execute("INSERT INTO page_redirects(source_path,target_page_id) VALUES('NewsletterAlias',1)")
    db.commit()
    assert CURRENT in html(PAGE)
    assert CURRENT in html(SOURCE)
    assert OLD in html(revision) and OLD_TITLE in html(revision)
    assert OLD in html(diff) and CURRENT in html(diff)
    assert USER_COMMENT in html(HISTORY) and USER_COMMENT in html(CHANGES)
    assert USER_COMMENT in html("/~nuova",RAW_USER)
    assert PAGE in result(q=CURRENT,mode="text")
    assert MISSING in html(LIST)

    before = db.execute("SELECT markdown,html,toc_html,render_version,updated_at FROM pages WHERE id=1").fetchone()
    change(form())
    assert db.execute("SELECT markdown,html,toc_html,render_version,updated_at FROM pages WHERE id=1").fetchone() == before

    for session in (None, RAW_USER, "f"*64):
        page = html(PAGE,session)
        no_secrets(page)
        assert PLACEHOLDER in page and PUBLIC_TITLE in page
        assert "/~categoria/Hardware" in page and LIST in page
        assert f'href="{SOURCE}"' not in page
        assert f'href="{EDIT}"' not in page
        assert PATH not in page
        assert "Accedi per modificare" not in page
        assert "desktop-only-toc" not in page
        for path in (SOURCE,revision,diff,f"/~revisione/999999{PAGE}"):
            denied = html(path,session,403)
            no_secrets(denied)
            assert PLACEHOLDER in denied
        # The existence and activity metadata are public, not the comments
        # or controls for reading specific revisions.
        history = html(HISTORY,session)
        no_secrets(history)
        assert f'>{old_rev}</td>' in history
        assert "testuser" in history and "teststaff" in history
        assert f"/~revisione/{old_rev}{PAGE}" not in history
        assert "Confronta revisioni" not in history
        recent = html(CHANGES,session)
        no_secrets(recent)
        assert PAGE in recent and "PublicChildComment" in recent
        assert f"/~revisione/{old_rev}{PAGE}" not in recent
        assert f"/~diff{PAGE}" not in recent
        assert result(session,q=CURRENT,mode="text") == []
        assert result(session,q=PUBLIC_TITLE,mode="title") == [PAGE]
        assert PAGE in result(session,category=category)
        assert child in result(session,q=PAGE[1:],mode="subpages")
        assert "ChildPublicMarker" in html(child,session)
        assert PAGE in html("/~categoria/Hardware",session)
        assert expect(request("/NewsletterAlias",session=session),307)[1]["Location"] == PAGE
        # Public real attachments and shared image remain readable.
        for url in (media,foreign):
            assert expect(request(url,session=session),200)[2] == data
        listing = html(LIST,session)
        no_secrets(listing)
        assert media in listing and foreign in listing
        assert not api(request(LIST+"?format=json",session=session))["can_upload"]
        assert media in html(child,session)
    head = expect(request(SOURCE,method="HEAD"),403)
    assert head[2] == b"" and head[1]["Cache-Control"] == "no-store"
    expect(request(EDIT,session=RAW_USER),403)
    no_secrets(html("/~nuova",RAW_USER))
    no_secrets(html("/~modifica/Other",RAW_USER))
    print("PASS: visitor/trusted user/invalid cookie, no hidden markers in page/history/activity/editor suggestions, title/category/child/redirect and media public")

    for session in (RAW_STAFF,RAW_ADMIN):
        body = html(PAGE,session)
        assert CURRENT in body and HEADING in body and PUBLIC_TITLE in body
        assert FORUM_TOPIC in body and "Contenuto nascosto" in body
        assert f'href="{PATH}">Mostra contenuto</a>' in body
        assert CURRENT in html(SOURCE,session)
        assert OLD in html(revision,session)
        assert OLD in html(diff,session) and CURRENT in html(diff,session)
        assert USER_COMMENT in html(HISTORY,session)
        assert STAFF_COMMENT in html(CHANGES,session)
        assert PAGE in result(session,q=CURRENT,mode="text")
        assert MISSING in html(LIST,session)
    assert STAFF_COMMENT in html("/~nuova",RAW_STAFF)
    assert USER_COMMENT in text(checked("/~admin/utenti/1"))
    expect(request("/~admin/utenti/1",session=RAW_STAFF),403)

    # Synthetic cached data distinguishes cache from dynamic fallback.
    db.execute("UPDATE pages SET html=?,toc_html=? WHERE id=1",
               (f"<p>{HTML_MARKER}</p>",f"<p>{TOC_MARKER}</p>"))
    db.commit()
    assert HTML_MARKER in html(PAGE,RAW_STAFF) and TOC_MARKER in html(PAGE,RAW_STAFF)
    no_secrets(html(PAGE))
    no_secrets(html(PAGE,RAW_USER))
    db.execute("UPDATE pages SET html=NULL,toc_html=NULL,render_version=NULL WHERE id=1")
    db.commit()
    assert CURRENT in html(PAGE,RAW_STAFF)
    no_secrets(html(PAGE))
    db.execute("UPDATE pages SET html=?,toc_html=?,render_version=? WHERE id=1",before[1:4])
    db.commit()
    assert db.execute("SELECT markdown,html,toc_html,render_version,updated_at FROM pages WHERE id=1").fetchone() == before
    print("PASS: staff/admin full content, specific revision/diff, comments; protected cached HTML, TOC and dynamic fallback")

    # Home alias and an independent trashed state.
    expect(post_json("/~nuova",{"path":"Documentazione","markdown":"PrivateHomeMarker"},RAW_STAFF),200)
    home_path = "/~visibilita/Documentazione"
    change(form(home_path),path=home_path)
    assert PLACEHOLDER in html("/") and "PrivateHomeMarker" not in html("/")
    assert "PrivateHomeMarker" in html("/",RAW_STAFF)
    change(form(home_path),path=home_path)
    assert "PrivateHomeMarker" in html("/")
    state_path = "/~stato-pagina"+PAGE
    expect(post_form(state_path,dict(confirmation(state_path,RAW_STAFF),comment=TRASH_REASON),RAW_STAFF),303)
    for path in (PAGE,HISTORY,CHANGES,LIST,"/~cestino"):
        no_secrets(html(path))
        assert TRASH_REASON in html(path,RAW_STAFF), path
    expect(post_form(state_path,confirmation(state_path,RAW_STAFF),RAW_STAFF),303)
    assert PLACEHOLDER in html(PAGE)
    assert db.execute("SELECT is_hidden,trashed_at FROM pages WHERE id=1").fetchone() == (1,None)

    # Antispam restricts contribution, not reading; maintenance is global.
    set_moderation(3)
    assert CURRENT in html(PAGE,RAW_STAFF)
    assert CURRENT in html(SOURCE,RAW_STAFF)
    assert PAGE in result(RAW_STAFF,q=CURRENT,mode="text")
    assert PATH not in html(PAGE,RAW_STAFF)
    expect(request(EDIT,session=RAW_STAFF),403)
    expect(request(PATH,session=RAW_STAFF),403)
    set_moderation(0)
    maintenance_change(dict(maintenance_form(),enabled=1,message=MESSAGE))
    closed(request(PAGE,session=RAW_STAFF))
    closed(request(media))
    assert CURRENT in html(PAGE,RAW_ADMIN)
    maintenance_change(dict(maintenance_form(),enabled=0,message=MESSAGE))

    # Demotion then revocation of a previously privileged exact session.
    db.execute("UPDATE users SET role='user' WHERE id=2")
    db.commit()
    no_secrets(html(PAGE,RAW_STAFF))
    no_secrets(html("/~nuova",RAW_STAFF))
    expect(request(SOURCE,session=RAW_STAFF),403)
    db.execute("UPDATE users SET role='staff' WHERE id=2")
    db.execute("DELETE FROM user_sessions WHERE user_id=2")
    db.commit()
    no_secrets(html(PAGE,RAW_STAFF))
    expect(request(SOURCE,session=RAW_STAFF),403)

    change(form(PATH,RAW_ADMIN),session=RAW_ADMIN)
    assert CURRENT in html(PAGE) and CURRENT in html(SOURCE)
    assert OLD in html(revision) and OLD in html(diff)
    assert USER_COMMENT in html(HISTORY) and USER_COMMENT in html(CHANGES)
    assert USER_COMMENT in html("/~nuova",RAW_USER)
    assert PAGE in result(q=CURRENT,mode="text")
    assert db.execute("SELECT is_hidden,visibility_version FROM pages WHERE id=1").fetchone() == (0,2)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: home, independent trash reason, emergency/read-only, maintenance, demotion/revocation and re-publication")


if __name__ == "__main__":
    run_with_server(case)
