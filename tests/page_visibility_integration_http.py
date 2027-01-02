"""Cross-feature visibility regression, using a disposable wiki and media store.
Build with cargo build --locked; stop the normal server on port 3000.
"""
from itertools import product

from attachments_http import (
    main as run_with_server, PAGE, LIST, RAW_USER, RAW_STAFF, RAW_ADMIN,
    request, expect, text, api, csrf_for, upload, png,
)
from page_lifecycle_http import confirmation, post_form, post_json, restore_csrf
from page_protection_http import form as protection_form, change as protection_change
from page_visibility_http import form as visibility_form, change as visibility_change
from page_visibility_read_http import edit, html, PLACEHOLDER
from page_rename_http import rename_form, alias_location
from page_delete_http import delete_preview, fields
from admin_panel_http import checked

PROTECTION = "/~protezione" + PAGE
VISIBILITY = "/~visibilita" + PAGE
LIFECYCLE = "/~stato-pagina" + PAGE
MANAGE = "/~gestione-allegati" + PAGE
MOVED = "/Hardware/Video/VisibilityMoved"
CONSUMER = "/VisibilityConsumer"
OLD = "CrossVisibilityOldMarkerA722"
CURRENT = "CrossVisibilityCurrentMarkerB833"


def attachment_form(action, target, session):
    body = html(f"{MANAGE}?action={action}&id={target}", session)
    return dict(fields(body, "csrf", "confirmation"), action=action, id=target)


def case(db, storage):
    # A trusted user is still subject to all three per-page restrictions.
    db.execute("UPDATE users SET is_trusted=1 WHERE id=1")
    db.commit()
    data = png((7, 23, 41))
    alternate = png((11, 37, 59))
    token = csrf_for(LIST, RAW_USER)
    expect(upload(LIST, RAW_USER, token, "cross-shared.png", data), 303)
    expect(upload(LIST, RAW_USER, token, "cross-spare.png", alternate), 303)
    shared, key = db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=1 AND file_name='cross-shared.png'").fetchone()
    spare, spare_key = db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=1 AND file_name='cross-spare.png'").fetchone()
    media = f"/~media/{shared}/cross-shared.png"
    unused = f"/~media/{spare}/cross-spare.png"
    child = PAGE + "/Child"
    expect(post_json("/~nuova", {"path": child[1:], "markdown": "IndependentChild"}, RAW_USER), 200)
    expect(post_json("/~nuova", {"path": CONSUMER[1:], "markdown": f"![Shared]({media})"}, RAW_USER), 200)
    old_rev = edit(db, RAW_USER, f"{OLD}\n\n![Shared]({media})", "Cross visibility", "Old cross revision")
    current_rev = edit(db, RAW_USER, f"{CURRENT}\n\n![Shared]({media})", "Cross visibility", "Current cross revision")
    # The remaining direct SQL fixtures are empty. Mark their known-empty
    # derived bundles current so replacement/deletion can use the full index.
    version = db.execute("SELECT render_version FROM pages WHERE id=1").fetchone()[0]
    assert version is not None
    db.execute("UPDATE pages SET render_version=?,html='',toc_html='' WHERE id IN (2,3,4) AND markdown=''", (version,))
    db.commit()

    restore_path = f"/~ripristina/{old_rev}{PAGE}"
    stale_restore = dict(page_id=1, expected_revision=current_rev, csrf=restore_csrf(restore_path, RAW_USER))
    stale_trash = attachment_form("trash", spare, RAW_USER)
    stale_replace = api(upload(LIST+"?format=json", RAW_USER, token, "cross-shared.png", alternate), 409)["replacement"]["token"]

    def revision():
        return db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=1").fetchone()[0]

    def flags():
        return db.execute("SELECT is_protected,is_hidden,trashed_at IS NOT NULL,write_restricted,effective_write_restricted,protection_version,visibility_version FROM pages WHERE id=1").fetchone()

    def inspect(protected, hidden, trashed):
        restricted = bool(protected or hidden or trashed)
        assert flags()[:5] == (protected, hidden, trashed, int(bool(protected or trashed)), int(restricted))
        for session in (None, RAW_USER, RAW_STAFF, RAW_ADMIN):
            can_read = not hidden or session in (RAW_STAFF, RAW_ADMIN)
            view = html(PAGE, session)
            assert (CURRENT in view) == can_read, (flags(), session)
            assert (PLACEHOLDER in view) == (not can_read), (flags(), session)
            source = html("/~sorgente"+PAGE, session, 200 if can_read else 403)
            historical = html(f"/~revisione/{old_rev}{PAGE}", session, 200 if can_read else 403)
            assert (CURRENT in source) == can_read
            assert (OLD in historical) == can_read
            assert expect(request(media, session=session), 200)[2] == data
            assert "IndependentChild" in html(child, session)
            assert media in html(CONSUMER, session)
        expect(request("/~modifica"+PAGE, session=RAW_USER), 403 if restricted else 200)
        expect(request("/~modifica"+PAGE, session=RAW_STAFF), 200)
        expect(request("/~modifica"+child, session=RAW_USER), 200)
        assert api(request(LIST+"?format=json", session=RAW_USER))["can_upload"] == (not restricted)
        assert api(request(LIST+"?format=json", session=RAW_STAFF))["can_upload"]

    # Visit all eight boolean combinations through the real routes, with
    # exactly one flag toggled per step. Only lifecycle changes add revisions.
    steps = [
        (None,         (0,0,0)),
        ("protection", (1,0,0)),
        ("visibility", (1,1,0)),
        ("lifecycle",  (1,1,1)),
        ("protection", (0,1,1)),
        ("visibility", (0,0,1)),
        ("protection", (1,0,1)),
        ("lifecycle",  (1,0,0)),
        ("protection", (0,0,0)),
        ("visibility", (0,1,0)),
    ]
    seen = set()
    for action, expected in steps:
        previous_rev = revision()
        pver, vver = flags()[-2:]
        if action == "protection":
            protection_change(protection_form(PROTECTION), path=PROTECTION)
        elif action == "visibility":
            visibility_change(visibility_form(VISIBILITY), path=VISIBILITY)
        elif action == "lifecycle":
            expect(post_form(LIFECYCLE, confirmation(LIFECYCLE, RAW_STAFF), RAW_STAFF), 303)
        assert revision() == previous_rev + int(action == "lifecycle")
        assert flags()[-2:] == (pver + int(action == "protection"), vver + int(action == "visibility"))
        inspect(*expected)
        seen.add(expected)
    assert seen == set(product((0,1), repeat=3))
    print("PASS: all eight combinations of protection, visibility and trash, separate versions/revisions, public active media and independent child")

    # A standard user holding old confirmation forms cannot mutate the now
    # hidden but otherwise unrestricted owner. Staff may still manage it.
    before = revision()
    expect(post_form(restore_path, stale_restore, RAW_USER), 403)
    expect(post_form(restore_path, dict(stale_restore, expected_revision=before), RAW_USER), 403)
    expect(post_form(MANAGE, stale_trash, RAW_USER), 403)
    expect(upload(LIST, RAW_USER, token, "cross-shared.png", alternate, confirmation=stale_replace), 403)
    assert revision() == before and not db.execute("SELECT id FROM attachment_trash").fetchall()
    assert expect(request(media), 200)[2] == data
    assert expect(request(unused), 200)[2] == alternate
    expect(post_form(MANAGE, attachment_form("trash", spare, RAW_STAFF), RAW_STAFF), 303)
    tid = db.execute("SELECT id FROM attachment_trash WHERE attachment_id=?", (spare,)).fetchone()[0]
    private = f"/~media-cestino/{tid}"
    expect(request(unused), 404)
    for session in (None, RAW_USER):
        expect(request(private, session=session), 404)
        assert private not in html(LIST, session)
    assert expect(request(private, session=RAW_STAFF), 200)[2] == alternate
    expect(post_form(MANAGE, attachment_form("restore", tid, RAW_STAFF), RAW_STAFF), 303)
    assert expect(request(unused), 200)[2] == alternate
    expect(request(private, session=RAW_STAFF), 404)
    staff_restore = dict(page_id=1, expected_revision=revision(), csrf=restore_csrf(restore_path, RAW_STAFF))
    expect(post_form(restore_path, staff_restore, RAW_STAFF), 303)
    assert flags()[:5] == (0,1,0,0,1)
    assert OLD in html(PAGE, RAW_STAFF) and OLD not in html(PAGE)
    assert media in html(CONSUMER)
    print("PASS: old user forms denied, staff attachment trash/preview/restore and historical restore preserve current visibility")

    # Renaming the hidden page must preserve its identity and hidden state.
    old_form = visibility_form(VISIBILITY)
    rename, _ = rename_form(PAGE, RAW_STAFF)
    expect(post_form("/~rinomina"+PAGE, dict(rename, new_path=MOVED, create_redirect="1"), RAW_STAFF), 303)
    assert db.execute("SELECT id,is_hidden,visibility_version FROM pages WHERE path=?", (MOVED[1:],)).fetchone() == (1,1,int(old_form["expected_version"]))
    alias_location(PAGE, MOVED)
    assert PLACEHOLDER in html(MOVED) and OLD not in html(MOVED)
    assert OLD in html(MOVED, RAW_STAFF)
    for path in ("/~sorgente", f"/~revisione/{old_rev}"):
        expect(request(path+MOVED), 403)
    expect(request("/~sorgente"+PAGE), 404)
    visibility_change(old_form, status=404)
    assert media in html("/~allegati"+MOVED)
    assert expect(request(media), 200)[2] == data
    assert "IndependentChild" in html(child)

    # Deletion of a hidden owner still preserves shared active attachments;
    # unused owned attachments go to the private archive, as usual.
    delete, _ = delete_preview("/~elimina"+MOVED, RAW_ADMIN)
    expect(post_form("/~elimina"+MOVED, delete, RAW_ADMIN), 303)
    expect(request(PAGE), 404)
    expect(request(MOVED), 404)
    assert "IndependentChild" in html(child)
    assert media in html(CONSUMER) and expect(request(media), 200)[2] == data
    assert db.execute("SELECT owner_page_id,detached_from_path,active_storage_key FROM attachments WHERE id=?", (shared,)).fetchone() == (None,MOVED[1:],key)
    assert db.execute("SELECT owner_page_id,active_storage_key FROM attachments WHERE id=?", (spare,)).fetchone() == (None,None)
    assert (storage/key).read_bytes() == data and (storage/spare_key).read_bytes() == alternate
    assert db.execute("SELECT COUNT(*) FROM page_revisions WHERE page_id=1").fetchone() == (0,)
    assert db.execute("SELECT COUNT(*) FROM page_visibility_changes WHERE page_id IS NULL AND page_path=?", (PAGE[1:],)).fetchone() == (3,)
    assert PAGE[1:] + " (pagina eliminata)" in text(checked("/~admin/registro"))
    # Recreating the old path cannot inherit the prior identity or visibility.
    expect(post_json("/~nuova", {"path": PAGE[1:], "markdown": "FreshPublicPage"}, RAW_USER), 200)
    new_id, hidden, protection, visibility_version = db.execute("SELECT id,is_hidden,is_protected,visibility_version FROM pages WHERE path=?", (PAGE[1:],)).fetchone()
    assert new_id != 1 and (hidden, protection, visibility_version) == (0,0,0)
    visibility_change(old_form, status=409)
    assert "FreshPublicPage" in html(PAGE) and OLD not in html(PAGE)
    assert expect(request(media), 200)[2] == data
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: hidden rename/alias, deletion, shared media, retained audit, fresh page identity and database integrity")


if __name__ == "__main__":
    run_with_server(case)
