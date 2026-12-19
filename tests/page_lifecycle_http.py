"""Real HTTP lifecycle test; cargo build --locked, normal server stopped.
Reuses the isolated server/fixture setup from attachments_http.py.
"""
import json
import re
from urllib.parse import urlencode

from attachments_http import (
    main as run_with_server, PAGE, LIST, PROTECTED, RAW_USER, RAW_STAFF, RAW_ADMIN,
    request, expect, text, csrf_for, api, upload, png,
)

STATE = "/~stato-pagina" + PAGE
EDIT = "/~modifica" + PAGE
JSON_HEADERS = {"Content-Type": "application/json"}
FORM_HEADERS = {"Content-Type": "application/x-www-form-urlencoded"}


def post_json(path, payload, session):
    return request(path, "POST", json.dumps(payload), JSON_HEADERS, session)


def post_form(path, payload, session):
    return request(path, "POST", urlencode(payload), FORM_HEADERS, session)


def confirmation(path, session):
    response = expect(request(path, session=session), 200)
    assert response[1]["Cache-Control"] == "no-store"
    html = text(response)
    return {name: re.search(r'name="' + name + r'" value="([^"]+)"', html).group(1)
            for name in ("page_id", "expected_revision", "csrf", "action")}


def restore_csrf(path, session):
    html = text(expect(request(path, session=session), 200))
    return re.search(r'name="csrf"\s+value="([a-f0-9]{64})"', html).group(1)


def editor_guard(path, page_id, revision, session):
    html = text(expect(request(path, session=session), 200))
    return {"page_id": page_id, "base_revision": revision,
            "csrf": re.search(r'data-csrf="([a-f0-9]{64})"', html).group(1)}


def snapshot(db):
    return db.execute("""SELECT id,path,title,markdown,html,toc_html,render_version,is_protected,forum_topic_id
                         FROM pages WHERE id=1""").fetchone()


def latest(db):
    return db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=1").fetchone()[0]


def case(db, storage):
    assert "Il cestino è vuoto" in text(expect(request("/~cestino"), 200))
    # Owner/consumer pages plus a real published blob and a discarded blob.
    token = csrf_for(LIST, RAW_USER)
    data = png((255, 0, 0))
    expect(upload(LIST, RAW_USER, token, "shared.png", data), 303)
    aid, key = db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=1").fetchone()
    media = f"/~media/{aid}/shared.png"
    shared = "GuideCondivisaLifecycle"
    expect(post_json("/~nuova", {"path": shared, "markdown": f"![Image]({media})"}, RAW_USER), 200)
    assert db.execute("SELECT COUNT(*) FROM attachment_references WHERE attachment_id=?", (aid,)).fetchone() == (1,)
    trash_key = "f"*64
    discarded = png((0, 0, 255))
    (storage / trash_key).write_bytes(discarded)
    tid = db.execute("""INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at)
                         VALUES(?,?,'image/png',?,CURRENT_TIMESTAMP)""", (aid,trash_key,len(discarded))).lastrowid
    db.commit()

    # Publish a content/metadata revision; capture the last ordinary snapshot.
    guard = editor_guard(EDIT, 1, latest(db), RAW_USER)
    lease = api_like_lock(guard, RAW_USER)
    expect(post_json(EDIT, dict(guard, token=lease, markdown="Guida originale",
                                custom_title="Schede video AMD",
                                metadata={"versions":["24.04"],"forum_url":""}), RAW_USER), 200)
    initial = snapshot(db)
    rev = latest(db)
    stale_editor = editor_guard(EDIT, 1, rev, RAW_USER)
    old_restore_path = "/~ripristina/1" + PAGE
    old_restore = {"page_id":1, "expected_revision":rev, "csrf":restore_csrf(old_restore_path, RAW_USER)}
    assert expect(request(f"/~media-cestino/{tid}", session=RAW_USER), 200)[2] == discarded

    expect(request(STATE), 303)
    expect(request(STATE, session=RAW_USER), 403)
    form = confirmation(STATE, RAW_STAFF)
    assert form["action"] == "trash"
    expect(post_form(STATE, form, None), 401)
    expect(post_form(STATE, form, RAW_USER), 403)
    expect(post_form(STATE, dict(form, csrf="wrong"), RAW_STAFF), 403)
    expect(post_form(STATE, dict(form, comment="x"*251), RAW_STAFF), 400)
    expect(post_form(STATE, dict(form, expected_revision=rev-1), RAW_STAFF), 409)
    lease = api_like_lock(stale_editor, RAW_USER)
    expect(request(STATE, session=RAW_STAFF), 409)
    expect(post_form(STATE, form, RAW_STAFF), 409)
    expect(post_json("/~blocco/rilascia", dict(stale_editor,token=lease), RAW_USER), 204)
    assert latest(db) == rev and snapshot(db) == initial

    # Failure while recording the revision must roll back the state change.
    db.execute("""CREATE TRIGGER test_lifecycle_failure BEFORE INSERT ON page_revisions
                  WHEN NEW.revision_kind='trash' BEGIN SELECT RAISE(ABORT,'test failure'); END""")
    db.commit()
    expect(post_form(STATE, form, RAW_STAFF), 500)
    assert latest(db) == rev
    assert db.execute("SELECT trashed_at FROM pages WHERE id=1").fetchone() == (None,)
    db.execute("DROP TRIGGER test_lifecycle_failure")
    db.commit()

    reason = "Vecchia guida <script>alert(1)</script>"
    result = expect(post_form(STATE, dict(form,comment=reason), RAW_STAFF), 303)
    assert result[1]["Location"] == PAGE
    assert snapshot(db) == initial
    assert db.execute("SELECT trashed_at IS NOT NULL,trashed_by,trash_reason,write_restricted FROM pages WHERE id=1").fetchone() == (1,2,reason,1)
    assert db.execute("SELECT revision_kind,author_id,comment FROM page_revisions WHERE page_id=1 AND revision_number=?", (rev+1,)).fetchone() == ("trash",2,reason)
    assert db.execute("""SELECT version FROM page_revision_ubuntu_releases v JOIN page_revisions r
                         ON r.id=v.revision_id WHERE r.page_id=1 AND r.revision_number=?""", (rev+1,)).fetchall() == [("24.04",)]
    expect(post_form(STATE, form, RAW_STAFF), 409)
    assert latest(db) == rev+1
    print("PASS: role, CSRF, explicit confirmation, stale state, active lease, rollback and atomic lifecycle event")

    public = expect(request(PAGE), 200)
    assert "Questa pagina è stata cestinata" in text(public) and reason in text(public)
    assert b"<script>alert(1)</script>" not in public[2]
    assert "Cestina pagina" not in text(expect(request(PAGE, session=RAW_USER), 200))
    assert "Ripristina pagina dal cestino" in text(expect(request(PAGE, session=RAW_STAFF), 200))
    assert PAGE in text(expect(request("/~cestino"),200)) and "teststaff" in text(expect(request("/~cestino"),200))
    for path in ("/~storico"+PAGE, "/ModificheRecenti"):
        assert "Pagina cestinata" in text(expect(request(path),200))
    expect(request("/~sorgente"+PAGE),200)
    expect(request("/~revisione/1"+PAGE,session=RAW_USER),200)
    expect(request(EDIT,session=RAW_USER),403)
    expect(post_json("/~blocco/acquisisci", stale_editor, RAW_USER),409)
    expect(post_json("/~blocco/acquisisci", dict(stale_editor,base_revision=rev+1), RAW_USER),409)
    expect(post_json(EDIT, dict(stale_editor,token=lease,markdown="Vietato"),RAW_USER),409)
    expect(request(old_restore_path,session=RAW_USER),403)
    expect(post_form(old_restore_path,dict(old_restore,expected_revision=rev+1),RAW_USER),403)
    assert not api(request(LIST+"?format=json",session=RAW_USER))["can_upload"]
    expect(upload(LIST,RAW_USER,token,"forbidden.png",data),403)
    expect(request(f"/~gestione-allegati{PAGE}?action=trash&id={aid}",session=RAW_USER),403)
    expect(request(f"/~media-cestino/{tid}",session=RAW_USER),404)
    assert expect(request(f"/~media-cestino/{tid}",session=RAW_STAFF),200)[2] == discarded
    assert expect(request(media),200)[2] == data
    assert media in text(expect(request("/"+shared),200))
    assert (storage/key).read_bytes() == data
    assert db.execute("SELECT COUNT(*) FROM attachment_references WHERE attachment_id=?", (aid,)).fetchone() == (1,)
    print("PASS: public warning/history/list, standard denied all writes and private previews, shared published media unaffected")

    # Staff can edit a trashed page (including metadata) and restore a revision,
    # but no lifecycle change may race an active editor.
    guard = editor_guard(EDIT,1,latest(db),RAW_STAFF)
    lease = api_like_lock(guard,RAW_STAFF)
    expect(request(STATE,session=RAW_ADMIN),409)
    expect(post_json(EDIT,dict(guard,token=lease,markdown="Indicazioni per il recupero"),RAW_STAFF),200)
    assert db.execute("SELECT trashed_at IS NOT NULL FROM pages WHERE id=1").fetchone() == (1,)
    admin_token = csrf_for(LIST,RAW_ADMIN)
    expect(upload(LIST,RAW_ADMIN,admin_token,"staff.png",data),303)
    staff_revision_restore = {"page_id":1, "expected_revision":latest(db),
                              "csrf":restore_csrf(old_restore_path,RAW_STAFF)}
    expect(post_form(old_restore_path,staff_revision_restore,RAW_STAFF),303)
    assert db.execute("SELECT trashed_at IS NOT NULL,trash_reason FROM pages WHERE id=1").fetchone() == (1,reason)

    restore = confirmation(STATE, RAW_ADMIN)
    assert restore["action"] == "restore"
    before = snapshot(db)
    guard = editor_guard(EDIT,1,latest(db),RAW_STAFF)
    lease = api_like_lock(guard,RAW_STAFF)
    expect(post_form(STATE,restore,RAW_ADMIN),409)
    # Expired lock no longer prevents a transition.
    db.execute("UPDATE page_edit_locks SET expires_at=datetime('now','-1 second') WHERE page_id=1")
    db.commit()
    expect(post_form(STATE,dict(restore,comment="Recuperata"),RAW_ADMIN),303)
    assert snapshot(db) == before
    assert db.execute("SELECT trashed_at,trashed_by,trash_reason,write_restricted FROM pages WHERE id=1").fetchone() == (None,None,None,0)
    assert db.execute("SELECT revision_kind,author_id,comment FROM page_revisions WHERE page_id=1 AND revision_number=?", (latest(db),)).fetchone() == ("restore",3,"Recuperata")
    assert "Il cestino è vuoto" in text(expect(request("/~cestino"),200))
    assert "Questa pagina è stata cestinata" not in text(expect(request(PAGE),200))
    assert "Pagina ripristinata dal cestino" in text(expect(request("/ModificheRecenti"),200))
    assert api(request(LIST+"?format=json",session=RAW_USER))["can_upload"]
    expect(request(EDIT,session=RAW_USER),200)
    expect(post_json("/~blocco/acquisisci",guard,RAW_STAFF),409)
    expect(post_form(STATE,restore,RAW_ADMIN),409)

    # Trashing/restoring a protected page must not accidentally unprotect it.
    protected_state = "/~stato-pagina/Protected"
    expect(post_form(protected_state,confirmation(protected_state,RAW_STAFF),RAW_STAFF),303)
    expect(post_form(protected_state,confirmation(protected_state,RAW_STAFF),RAW_STAFF),303)
    assert db.execute("SELECT is_protected,write_restricted FROM pages WHERE id=2").fetchone() == (1,1)
    expect(request("/~modifica/Protected",session=RAW_USER),403)
    assert not api(request(PROTECTED+"?format=json",session=RAW_USER))["can_upload"]
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: staff edits and revision restore while trashed, admin restore, expiry, stale editor, original protection and integrity")


def api_like_lock(guard, session):
    # This JSON endpoint does not use attachment-specific caching headers.
    return json.loads(expect(post_json("/~blocco/acquisisci",guard,session),200)[2])["token"]


if __name__ == "__main__":
    run_with_server(case)
