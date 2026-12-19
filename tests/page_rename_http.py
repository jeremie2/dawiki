"""Real HTTP rename/redirect smoke test. Build first; stop normal server."""
import re
from urllib.parse import quote

from attachments_http import (
    main as run_with_server, PAGE, LIST, RAW_USER, RAW_STAFF, RAW_ADMIN,
    request, expect, text, csrf_for, upload, png,
)
from page_lifecycle_http import post_json, post_form, editor_guard, api_like_lock, confirmation

RENAME = "/~rinomina" + PAGE
REDIRECTS = "/~redirect"
P1 = "/Hardware/Video/SchedeAMD"
P2 = "/Hardware/Grafica/Unità"
P2_URL = quote(P2, safe="/")


def rename_form(path, session):
    response = expect(request("/~rinomina"+path,session=session),200)
    assert response[1]["Cache-Control"] == "no-store"
    html = text(response)
    fields = {name: re.search(r'name="'+name+r'" value="([^"]+)"',html).group(1)
              for name in ("page_id","expected_revision","csrf")}
    return fields, html


def create_page(path, markdown="", **extra):
    return post_json("/~nuova",dict(path=path.lstrip("/"),markdown=markdown,**extra),RAW_USER)


def alias_location(path, target):
    response = expect(request(path),307)
    assert response[1]["Location"] == target
    assert response[1]["Cache-Control"] == "no-store"


def current_revision(db, page=1):
    return db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=?",(page,)).fetchone()[0]


def owner_snapshot(db):
    return db.execute("""SELECT id,markdown,html,toc_html,render_version,forum_topic_id,
                         is_protected,trashed_at,trashed_by,trash_reason FROM pages WHERE id=1""").fetchone()


def case(db,storage):
    data = png((255,0,0))
    token = csrf_for(LIST,RAW_USER)
    expect(upload(LIST,RAW_USER,token,"shared.png",data),303)
    attachment_id,key = db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=1").fetchone()
    media = f"/~media/{attachment_id}/shared.png"
    expect(create_page(PAGE+"/Child"),200)
    expect(create_page(PAGE+"/Child/Grandchild"),200)
    expect(create_page(PAGE+"Extra"),200)
    expect(create_page("/Consumer",f"![shared]({media})"),200)
    expect(create_page("/Documentazione"),200)
    expect(create_page("/static/blocked"),400)
    expect(create_page("/ModificheRecenti"),400)
    expect(create_page("/~redirect"),400)
    # Seed a real content/metadata snapshot and cache.
    guard = editor_guard("/~modifica"+PAGE,1,current_revision(db),RAW_USER)
    lease = api_like_lock(guard,RAW_USER)
    expect(post_json("/~modifica"+PAGE,dict(guard,token=lease,
        markdown=f"Guida originale\n\n![shared]({media})",
        metadata={"versions":["24.04"],"forum_url":""}),RAW_USER),200)
    old_revision = current_revision(db)
    before = owner_snapshot(db)
    refs = db.execute("SELECT * FROM attachment_references ORDER BY page_id,attachment_id,file_name").fetchall()

    expect(request(RENAME),303)
    expect(request(RENAME,session=RAW_USER),403)
    expect(request("/~rinomina/Documentazione",session=RAW_ADMIN),400)
    expect(request(REDIRECTS),303)
    expect(request(REDIRECTS,session=RAW_USER),403)
    assert "Nessun redirect presente" in text(expect(request(REDIRECTS,session=RAW_ADMIN),200))
    assert "Rinomina pagina" in text(expect(request(PAGE,session=RAW_STAFF),200))
    assert "Rinomina pagina" not in text(expect(request(PAGE,session=RAW_USER),200))

    form,html = rename_form(PAGE,RAW_STAFF)
    assert PAGE+"/Child" in html and PAGE+"/Child/Grandchild" in html
    assert PAGE+"Extra" not in html
    assert 'name="create_redirect" value="1" checked' in html
    def rename(data, session=RAW_STAFF, path=RENAME):
        return post_form(path,data,session)
    proposed = dict(form,new_path=P1,create_redirect="1")
    expect(rename(proposed,None),401)
    expect(rename(proposed,RAW_USER),403)
    expect(rename(dict(proposed,csrf="invalid")),403)
    expect(rename(dict(proposed,expected_revision=old_revision-1)),409)
    expect(rename(dict(proposed,new_path="/Other")),409)
    for invalid in (PAGE,"/static/x","/~redirect","/ModificheRecenti","Hardware/../Foo"):
        expect(rename(dict(proposed,new_path=invalid)),400)

    # Live locks prevent both a new form and an already loaded form.
    stale_guard = editor_guard("/~modifica"+PAGE,1,old_revision,RAW_USER)
    lease = api_like_lock(stale_guard,RAW_USER)
    expect(request(RENAME,session=RAW_STAFF),409)
    expect(rename(proposed),409)
    expect(post_json("/~blocco/rilascia",dict(stale_guard,token=lease),RAW_USER),204)
    # Force a failure after the path update and alias insert; both must roll back.
    db.execute("""CREATE TRIGGER test_rename_failure BEFORE INSERT ON page_revisions
                  WHEN NEW.revision_kind='rename' BEGIN SELECT RAISE(ABORT,'test failure'); END""")
    db.commit()
    expect(rename(proposed),500)
    assert db.execute("SELECT path,title FROM pages WHERE id=1").fetchone()==(PAGE[1:],"Amd")
    assert db.execute("SELECT COUNT(*) FROM page_redirects").fetchone()==(0,)
    assert current_revision(db)==old_revision
    db.execute("DROP TRIGGER test_rename_failure")
    db.commit()

    outcome = expect(rename(proposed),303)
    assert outcome[1]["Location"]==P1
    assert db.execute("SELECT path,title FROM pages WHERE id=1").fetchone()==(P1[1:],"SchedeAMD")
    assert db.execute("SELECT source_path,target_page_id,created_by FROM page_redirects").fetchone()==(PAGE[1:],1,2)
    assert db.execute("""SELECT revision_kind,author_id,comment FROM page_revisions
                         WHERE page_id=1 AND revision_number=?""",(old_revision+1,)).fetchone()==("rename",2,f"{PAGE} → {P1}")
    assert db.execute("""SELECT version FROM page_revision_ubuntu_releases v JOIN page_revisions r
                         ON r.id=v.revision_id WHERE r.page_id=1 AND r.revision_number=?""",(old_revision+1,)).fetchall()==[("24.04",)]
    assert owner_snapshot(db)==before
    assert db.execute("SELECT * FROM attachment_references ORDER BY page_id,attachment_id,file_name").fetchall()==refs
    assert expect(request(media),200)[2]==data and (storage/key).read_bytes()==data
    assert media in text(expect(request("/Consumer"),200))
    assert media in text(expect(request("/~allegati"+P1),200))
    for path in (PAGE+"/Child",PAGE+"/Child/Grandchild",PAGE+"Extra"):
        expect(request(path),200)
    alias_location(PAGE,P1)
    expect(request("/~modifica"+PAGE,session=RAW_STAFF),404)
    expect(request("/~sorgente"+PAGE),404)
    expect(create_page(PAGE),409)
    expect(post_json("/~blocco/acquisisci",stale_guard,RAW_USER),409)
    expect(rename(proposed),404)
    for path in ("/~storico"+P1,"/ModificheRecenti"):
        history = text(expect(request(path),200))
        assert "Pagina rinominata" in history and PAGE in history and P1 in history
    print("PASS: atomic rename, preserved snapshots, metadata and media, child warning, permissions, lock and cache")

    # A custom title survives a second rename; old aliases follow automatically.
    guard = editor_guard("/~modifica"+P1,1,current_revision(db),RAW_STAFF)
    lease = api_like_lock(guard,RAW_STAFF)
    current_markdown = db.execute("SELECT markdown FROM pages WHERE id=1").fetchone()[0]
    expect(post_json("/~modifica"+P1,dict(guard,token=lease,markdown=current_markdown,
        custom_title="Titolo personalizzato"),RAW_STAFF),200)
    form,_=rename_form(P1,RAW_ADMIN)
    # Even aliases pointing to the same page occupy the destination namespace.
    expect(rename(dict(form,new_path=PAGE),RAW_ADMIN,"/~rinomina"+P1),409)
    outcome=expect(rename(dict(form,new_path=P2),RAW_ADMIN,"/~rinomina"+P1),303)
    assert outcome[1]["Location"]==P2_URL
    assert db.execute("SELECT path,title FROM pages WHERE id=1").fetchone()==(P2[1:],"Titolo personalizzato")
    alias_location(PAGE,P2_URL)
    expect(request(P1),404)
    expect(request(P2_URL),200)
    expect(request("/~storico"+P2_URL),200)
    assert db.execute("SELECT COUNT(*) FROM page_redirects").fetchone()==(1,)
    print("PASS: Unicode Location, custom title, no redirect when unchecked, first alias follows repeated renames")

    # Manual aliases, role checks and stable deletion tickets.
    csrf=csrf_for(REDIRECTS,RAW_STAFF)
    def create_alias(source,target,session=RAW_STAFF,token=csrf):
        return post_form(REDIRECTS,{"source_path":source,"target_path":target,"csrf":token},session)
    expect(create_alias("Manuale",P2,RAW_USER),403)
    expect(create_alias("Manuale",P2,token="bad"),403)
    expect(create_alias("Manuale",PAGE),400)  # target is an alias, not a page
    expect(create_alias("Manuale","MissingPage"),400)
    expect(create_alias("Manuale","Manuale"),400)
    expect(create_alias("Other",P2),409)
    expect(create_alias(PAGE,P2),409)
    for reserved in ("Documentazione","ModificheRecenti","static/x","/~redirect"):
        expect(create_alias(reserved,P2),400)
    expect(create_alias("Manuale",P2),303)
    alias_location("/Manuale",P2_URL)
    rowid=db.execute("SELECT id FROM page_redirects WHERE source_path='Manuale'").fetchone()[0]
    assert "Manuale" in text(expect(request(REDIRECTS,session=RAW_STAFF),200))
    expect(create_page("/Manuale"),409)
    deletion={"id":rowid,"csrf":csrf}
    expect(post_form(REDIRECTS+"/elimina",deletion,RAW_USER),403)
    expect(post_form(REDIRECTS+"/elimina",deletion,RAW_STAFF),303)
    expect(request("/Manuale"),404)
    expect(create_alias("Manuale",P2),303)
    expect(post_form(REDIRECTS+"/elimina",deletion,RAW_STAFF),404)
    alias_location("/Manuale",P2_URL)
    new_id=db.execute("SELECT id FROM page_redirects WHERE source_path='Manuale'").fetchone()[0]
    expect(post_form(REDIRECTS+"/elimina",dict(deletion,id=new_id),RAW_STAFF),303)
    expect(create_page("/Manuale"),200)
    print("PASS: manual aliases, conflicts, target validation, service paths, stale deletion and freeing namespace")

    # State and protection follow a renamed page.
    state_path="/~stato-pagina/Protected"
    cf=confirmation(state_path,RAW_STAFF)
    expect(post_form(state_path,dict(cf,comment="Obsoleta"),RAW_STAFF),303)
    form,_=rename_form("/Protected",RAW_STAFF)
    expect(rename(dict(form,new_path="ProtectedMoved",create_redirect="1"),RAW_STAFF,"/~rinomina/Protected"),303)
    assert db.execute("SELECT id,is_protected,trashed_at IS NOT NULL,trash_reason FROM pages WHERE path='ProtectedMoved'").fetchone()==(2,1,1,"Obsoleta")
    alias_location("/Protected","/ProtectedMoved")
    assert "Questa pagina è stata cestinata" in text(expect(request("/ProtectedMoved"),200))
    expect(request("/~modifica/ProtectedMoved",session=RAW_USER),403)
    expect(request("/~modifica/ProtectedMoved",session=RAW_STAFF),200)
    assert db.execute("PRAGMA integrity_check").fetchall()==[("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall()==[]
    print("PASS: rename of protected/trashed page preserves state, permissions and integrity")


if __name__=="__main__":
    run_with_server(case)
