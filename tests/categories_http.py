"""Real route/authorization smoke test. Build first; stop normal server."""
import re
from urllib.parse import quote

from attachments_http import (
    main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN,
    expect, request, text, csrf_for,
)
from page_lifecycle_http import post_json, post_form, editor_guard, api_like_lock

INDEX = "/~categorie"
PUBLIC = "/~categoria/"
MANAGE = "/~gestione-categorie"


def public_page(name):
    return PUBLIC + quote(name, safe="")


def edit_form(path, session):
    response = expect(request(path, session=session), 200)
    assert response[1]["Cache-Control"] == "no-store"
    body = text(response)
    fields = {
        name: re.search(r'name="' + name + r'" value="([^"]+)"', body).group(1)
        for name in ("csrf", "expected_name", "expected_group")
    }
    return fields, body


def create_guide(path, cid, title=""):
    return post_json("/~nuova", {
        "path": path, "custom_title": title, "markdown": "Testo",
        "metadata": {"versions": [], "forum_url": "", "category_ids": [cid]},
    }, RAW_USER)


def case(db, _storage):
    index = text(expect(request(INDEX), 200))
    assert "Guide" in index and "Servizio" in index and "Comunità" in index
    assert public_page("Accessibilità") in index
    assert "Gestione categorie" not in index
    assert "Accedi per modificare" not in index
    expect(request(public_page("Accessibilità")), 200)
    expect(request(public_page("ACCESSIBILITÀ")), 200)
    expect(request(public_page("NonEsiste")), 404)
    assert "Nessuna pagina associata" in text(expect(request(public_page("WikiDoc")), 200))
    expect(request(MANAGE), 303)
    expect(request(MANAGE, session=RAW_USER), 403)
    assert "Gestione categorie" in text(expect(request(INDEX, session=RAW_STAFF), 200))

    token = csrf_for(MANAGE, RAW_STAFF)
    initial = {"name": "Unità video", "category_group": "guide", "csrf": token}
    expect(post_form(MANAGE, initial, None), 401)
    expect(post_form(MANAGE, initial, RAW_USER), 403)
    expect(post_form(MANAGE, dict(initial, csrf="invalid"), RAW_STAFF), 403)
    for invalid in ("", "a/b", "a?b", "..", "a#b", "<script>"):
        expect(post_form(MANAGE, dict(initial, name=invalid), RAW_STAFF), 400)
    expect(post_form(MANAGE, dict(initial, category_group="bad"), RAW_STAFF), 400)
    expect(post_form(MANAGE, initial, RAW_STAFF), 303)
    cid = db.execute("SELECT id FROM categories WHERE name=?", (initial["name"],)).fetchone()[0]
    edit = f"{MANAGE}/{cid}"
    expect(post_form(MANAGE, dict(initial, name="UNITÀ VIDEO"), RAW_STAFF), 409)
    expect(post_form(MANAGE, dict(initial, name="hardware"), RAW_STAFF), 409)
    expect(request(edit, session=RAW_USER), 403)
    guard, body = edit_form(edit, RAW_STAFF)
    assert guard["csrf"] != token
    assert "Elimina categoria" in body
    expect(post_form(edit, dict(guard, name="Altro", category_group="guide", csrf=token), RAW_STAFF), 403)

    # Real editor writes category IDs as part of the editorial snapshot.
    for path, title in [("Guide/Video", "Schede video"), ("Guide/Unità", ""), ("Guide/Cestinata", "")]:
        expect(create_guide(path, cid, title), 200)
    db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP WHERE path='Guide/Cestinata'")
    db.execute("INSERT INTO page_redirects(source_path,target_page_id) SELECT 'Guide/Alias',id FROM pages WHERE path='Guide/Video'")
    db.commit()

    url = public_page(initial["name"])
    result = text(expect(request(url), 200))
    assert "Guide/Video" in result and "Schede video" in result
    assert "Guide/Unità" in result and quote("/Guide/Unità", safe="/") in result
    assert "Guide/Cestinata" not in result and "Guide/Alias" not in result
    assert "2 pagine" in result
    assert url in text(expect(request("/Guide/Video"), 200))
    assert url in text(expect(request("/~revisione/1/Guide/Video"), 200))
    assert "Elimina categoria" not in edit_form(edit, RAW_STAFF)[1]
    expect(post_form(edit + "/elimina", guard, RAW_STAFF), 409)

    # Clearing a page leaves its historical reference (and trash also counts).
    page_id = db.execute("SELECT id FROM pages WHERE path='Guide/Video'").fetchone()[0]
    lease_guard = editor_guard("/~modifica/Guide/Video", page_id, 1, RAW_USER)
    lease = api_like_lock(lease_guard, RAW_USER)
    expect(post_json("/~modifica/Guide/Video", dict(
        lease_guard, token=lease, markdown="Testo",
        metadata={"versions": [], "forum_url": "", "category_ids": []},
    ), RAW_USER), 200)
    assert "Guide/Video" not in text(expect(request(url), 200))
    assert url in text(expect(request("/~revisione/1/Guide/Video"), 200))

    snapshots = {t: db.execute(f"SELECT * FROM {t} ORDER BY rowid").fetchall()
                 for t in ("pages", "page_revisions", "page_categories", "page_revision_categories")}
    admin_guard, _ = edit_form(edit, RAW_ADMIN)
    renamed = "Unità video e audio"
    expect(post_form(edit, dict(admin_guard, name=renamed, category_group="servizio"), RAW_ADMIN), 303)
    expect(request(url), 404)
    new_url = public_page(renamed)
    assert "Guide/Unità" in text(expect(request(new_url), 200))
    assert new_url in text(expect(request("/~revisione/1/Guide/Video"), 200))
    assert snapshots == {t: db.execute(f"SELECT * FROM {t} ORDER BY rowid").fetchall() for t in snapshots}
    expect(post_form(edit, dict(guard, name="Stale", category_group="guide"), RAW_STAFF), 409)
    assert db.execute("SELECT id,name,category_group FROM categories WHERE id=?", (cid,)).fetchone() == (cid, renamed, "servizio")

    # A category used only in history cannot be hard-deleted either.
    db.execute("DELETE FROM page_categories WHERE category_id=?", (cid,))
    db.commit()
    assert "Nessuna pagina associata" in text(expect(request(new_url), 200))
    guard, body = edit_form(edit, RAW_STAFF)
    assert "Elimina categoria" not in body
    expect(post_form(edit + "/elimina", guard, RAW_STAFF), 409)

    # Delete a truly unused catalog entry; recreating the name produces a new ID.
    unused = dict(initial, name="Temporanea")
    expect(post_form(MANAGE, unused, RAW_STAFF), 303)
    old_id = db.execute("SELECT id FROM categories WHERE name='Temporanea'").fetchone()[0]
    path = f"{MANAGE}/{old_id}"
    guard, _ = edit_form(path, RAW_STAFF)
    expect(post_form(path + "/elimina", guard, RAW_STAFF), 303)
    expect(post_form(MANAGE, unused, RAW_STAFF), 303)
    assert db.execute("SELECT id FROM categories WHERE name='Temporanea'").fetchone()[0] > old_id
    expect(post_form(path + "/elimina", guard, RAW_STAFF), 404)

    db.execute("UPDATE users SET role='user' WHERE id=2")
    db.commit()
    expect(post_form(MANAGE, dict(initial, name="Revocata"), RAW_STAFF), 403)
    expect(request(MANAGE, session=RAW_STAFF), 403)
    assert db.execute("SELECT COUNT(*) FROM categories WHERE name='Revocata'").fetchone() == (0,)
    print("PASS: public category pages, Unicode links, real editor memberships, staff/admin creation/rename/delete, stale forms, CSRF, historical and trashed protection")


if __name__ == "__main__":
    run_with_server(case)
