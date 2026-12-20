"""Real HTTP final lifecycle smoke test; disposable database and files.
Build with cargo build --locked and stop the normal server on port 3000.
"""
import re
from attachments_http import (
    main as run_with_server, PAGE, LIST, RAW_USER, RAW_STAFF, RAW_ADMIN,
    request, expect, text, csrf_for, upload, png,
)
from page_rename_http import create_page
from page_lifecycle_http import post_form, post_json, editor_guard, api_like_lock, confirmation

DELETE = "/~elimina" + PAGE
ARCHIVE = "/~archivio-allegati"
MANAGE = ARCHIVE + "/gestione"


def fields(html, *names):
    return {name: re.search(r'name="' + name + r'"\s+value="([^"]+)"',html).group(1) for name in names}


def delete_preview(path=DELETE, session=RAW_STAFF):
    response = expect(request(path,session=session),200)
    assert response[1]["Cache-Control"] == "no-store"
    html = text(response)
    return dict(fields(html,"page_id","csrf","confirmation"), confirmed="1"),html


def archive_preview(action, aid, session=RAW_STAFF):
    html = text(expect(request(MANAGE+f"?action={action}&id={aid}",session=session),200))
    return dict(fields(html,"csrf","confirmation"), action=action,id=aid),html


def case(db,storage):
    data = png((255,0,0))
    blue = png((0,0,255))
    # All four original fixture pages are empty, hence their complete current
    # derived bundles are empty too. New pages are rendered via the HTTP API.
    db.execute("UPDATE pages SET render_version=3,html='',toc_html=''")
    db.commit()
    token = csrf_for(LIST,RAW_USER)
    expect(upload(LIST,RAW_USER,token,"shared.png",data),303)
    expect(upload(LIST,RAW_USER,token,"own.png",blue),303)
    shared,key = db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=1 AND file_name='shared.png'").fetchone()
    own,own_key = db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=1 AND file_name='own.png'").fetchone()
    media = f"/~media/{shared}/shared.png"
    own_url = f"/~media/{own}/own.png"
    expect(create_page(PAGE+"/Child"),200)
    expect(create_page("/Consumer",f"![shared]({media})"),200)
    expect(create_page("/Retained",f"![shared]({media})"),200)
    state_path="/~stato-pagina/Retained"
    expect(post_form(state_path,confirmation(state_path,RAW_STAFF),RAW_STAFF),303)
    # Foreign-owned file used by the page to be deleted must be untouched.
    expect(upload("/~allegati/Other",RAW_USER,csrf_for("/~allegati/Other",RAW_USER),"else.png",data),303)
    foreign,foreign_key=db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=3").fetchone()
    revision = db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=1").fetchone()[0]
    editor = editor_guard("/~modifica"+PAGE,1,revision,RAW_USER)
    lease = api_like_lock(editor,RAW_USER)
    expect(post_json("/~modifica"+PAGE,dict(editor,token=lease,
        markdown=f"![own]({own_url})\n\n![foreign](/~media/{foreign}/else.png)",metadata={"versions":["24.04"],"forum_url":""}),RAW_USER),200)
    revision = db.execute("SELECT MAX(revision_number) FROM page_revisions WHERE page_id=1").fetchone()[0]
    old_editor = editor_guard("/~modifica"+PAGE,1,revision,RAW_USER)

    # Real previous copy plus pending marker on the shared attachment.
    pending_key = "f"*64
    assert pending_key not in (key,own_key,foreign_key)
    (storage/pending_key).write_bytes(blue)
    pending_id=db.execute("""INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at,purge_pending)
                             VALUES(?,?,'image/png',?,CURRENT_TIMESTAMP,1)""",(shared,pending_key,len(blue))).lastrowid
    db.execute("INSERT INTO page_redirects(source_path,target_page_id,created_by) VALUES('OldAmd',1,2)")
    db.commit()

    expect(request(DELETE),303)
    expect(request(DELETE,session=RAW_USER),403)
    expect(request("/~elimina/Documentazione",session=RAW_ADMIN),400)
    assert "Elimina definitivamente pagina" in text(expect(request(PAGE,session=RAW_STAFF),200))
    assert "Elimina definitivamente pagina" not in text(expect(request(PAGE,session=RAW_USER),200))
    form,html=delete_preview()
    assert "OldAmd" in html and PAGE+"/Child" in html and "Consumer" in html and "Retained" in html
    assert "own.png" in html and "shared.png" in html and own_key not in html and key not in html
    expect(post_form(DELETE,form,None),401)
    expect(post_form(DELETE,form,RAW_USER),403)
    expect(post_form(DELETE,form,RAW_ADMIN),403)
    expect(post_form(DELETE,dict(form,confirmed="0"),RAW_STAFF),400)
    expect(post_form(DELETE,dict(form,csrf="invalid"),RAW_STAFF),403)
    lease=api_like_lock(old_editor,RAW_USER)
    expect(request(DELETE,session=RAW_STAFF),409)
    expect(post_form(DELETE,form,RAW_STAFF),409)
    expect(post_json("/~blocco/rilascia",dict(old_editor,token=lease),RAW_USER),204)
    db.execute("UPDATE pages SET render_version=2 WHERE id=4")
    db.commit()
    expect(request(DELETE,session=RAW_STAFF),409)
    expect(post_form(DELETE,form,RAW_STAFF),409)
    db.execute("UPDATE pages SET render_version=3 WHERE id=4")
    db.commit()
    # Other current references and redirect set are part of the digest.
    expect(create_page("/LateConsumer",f"![shared]({media})"),200)
    expect(post_form(DELETE,form,RAW_STAFF),409)
    form,_=delete_preview()
    db.execute("INSERT INTO page_redirects(source_path,target_page_id,created_by) VALUES('AnotherAlias',1,2)")
    db.commit()
    expect(post_form(DELETE,form,RAW_STAFF),409)
    form,_=delete_preview()
    db.execute("UPDATE users SET role='user' WHERE id=2")
    db.commit()
    expect(post_form(DELETE,form,RAW_STAFF),403)
    db.execute("UPDATE users SET role='staff' WHERE id=2")
    db.commit()
    print("PASS: direct deletion permissions, scope, explicit checkbox, active lock, incomplete index, changed usage/aliases and role")

    before = set(storage.iterdir())
    db.execute("""CREATE TRIGGER test_fail_delete BEFORE DELETE ON pages WHEN OLD.id=1
                  BEGIN SELECT RAISE(ABORT,'simulated failure'); END""")
    db.commit()
    expect(post_form(DELETE,form,RAW_STAFF),500)
    assert db.execute("SELECT owner_page_id,active_storage_key FROM attachments WHERE id=?",(own,)).fetchone()==(1,own_key)
    assert db.execute("SELECT COUNT(*) FROM page_redirects WHERE target_page_id=1").fetchone()==(2,)
    assert set(storage.iterdir())==before
    db.execute("DROP TRIGGER test_fail_delete")
    db.commit()
    result=expect(post_form(DELETE,form,RAW_STAFF),303)
    assert result[1]["Location"]=="/~cestino?deleted=1"
    expect(request(PAGE),404)
    expect(request("/OldAmd"),404)
    expect(request("/AnotherAlias"),404)
    expect(request(PAGE+"/Child"),200)
    assert db.execute("SELECT id FROM retired_page_ids WHERE id=1").fetchone()==(1,)
    assert not db.execute("SELECT id FROM page_revisions WHERE page_id=1").fetchall()
    assert db.execute("SELECT owner_page_id,detached_from_path,active_storage_key FROM attachments WHERE id=?",(shared,)).fetchone()==(None,PAGE[1:],key)
    assert db.execute("SELECT owner_page_id,active_storage_key FROM attachments WHERE id=?",(own,)).fetchone()==(None,None)
    assert db.execute("SELECT owner_page_id,active_storage_key FROM attachments WHERE id=?",(foreign,)).fetchone()==(3,foreign_key)
    assert expect(request(media),200)[2]==data
    expect(request(own_url),404)
    assert set(storage.iterdir())==before
    own_tid=db.execute("SELECT id FROM attachment_trash WHERE storage_key=?",(own_key,)).fetchone()[0]
    assert db.execute("SELECT purge_pending FROM attachment_trash WHERE id=?",(pending_id,)).fetchone()==(1,)
    expect(request(f"/~media-cestino/{own_tid}",session=RAW_USER),404)
    assert expect(request(f"/~media-cestino/{own_tid}",session=RAW_STAFF),200)[2]==blue
    expect(request(f"/~media-cestino/{pending_id}",session=RAW_STAFF),404)
    # Only the shared image is a main-list item. The unused, inactive
    # identity is still manageable from its recoverable trash row.
    archive_html = text(expect(request(ARCHIVE,session=RAW_STAFF),200))
    main,trash_html = archive_html.split('<details class="attachment-trash"',1)
    assert f'id="allegato-{shared}"' in main
    assert "own.png" not in main
    assert "own.png" in trash_html and f"/~media-cestino/{own_tid}" in trash_html
    assert f'href="#allegato-{own}"' not in trash_html
    assert f"/~archivio-allegati/sostituisci/{own}" in trash_html
    assert f'href="#allegato-{shared}"' in trash_html
    # An incomplete index must not hide potentially used inactive identities.
    db.execute("UPDATE pages SET render_version=2 WHERE id=4")
    db.commit()
    assert f'id="allegato-{own}"' in text(expect(request(ARCHIVE,session=RAW_STAFF),200))
    db.execute("UPDATE pages SET render_version=3 WHERE id=4")
    db.commit()
    assert ARCHIVE+f"#allegato-{shared}" in text(expect(request("/~allegati/Consumer",session=RAW_STAFF),200))
    expect(request(ARCHIVE,session=RAW_USER),403)
    print("PASS: transaction rollback, page/history/aliases removed, children intact, shared media unchanged, unused file recoverable, pending file retained")

    # Recreate the path: old forms and attachment associations cannot apply.
    expect(create_page(PAGE),200)
    new_id=db.execute("SELECT id FROM pages WHERE path=?",(PAGE[1:],)).fetchone()[0]
    assert new_id!=1
    expect(post_form(DELETE,form,RAW_STAFF),409)
    expect(post_json("/~blocco/acquisisci",old_editor,RAW_USER),409)
    expect(upload(LIST,RAW_USER,csrf_for(LIST,RAW_USER),"shared.png",blue),303)
    new_aid=db.execute("SELECT id FROM attachments WHERE owner_page_id=?",(new_id,)).fetchone()[0]
    assert new_aid!=shared
    assert expect(request(media),200)[2]==data
    expect(request(MANAGE+f"?action=trash&id={new_aid}",session=RAW_STAFF),409)
    expect(request("/~gestione-allegati"+PAGE+f"?action=trash&id={shared}",session=RAW_STAFF),409)

    # Update detached identity through the archive, with same-name validation.
    replace=ARCHIVE+f"/sostituisci/{shared}"
    expect(request(replace,session=RAW_USER),403)
    html=text(expect(request(replace,session=RAW_STAFF),200))
    upload_fields=fields(html,"csrf","confirmation")
    expect(upload(replace,RAW_USER,upload_fields["csrf"],"shared.png",blue,confirmation=upload_fields["confirmation"]),403)
    expect(upload(replace,RAW_STAFF,upload_fields["csrf"],"wrong.png",blue,confirmation=upload_fields["confirmation"]),400)
    expect(upload(replace,RAW_STAFF,upload_fields["csrf"],"shared.png",blue,confirmation=upload_fields["confirmation"]),303)
    assert expect(request(media),200)[2]==blue
    expect(upload(replace,RAW_STAFF,upload_fields["csrf"],"shared.png",data,confirmation=upload_fields["confirmation"]),409)
    previous=db.execute("SELECT id FROM attachment_trash WHERE storage_key=?",(key,)).fetchone()[0]
    restore,html=archive_preview("restore",previous)
    assert "Consumer" in html
    expect(post_form(MANAGE,restore,RAW_USER),403)
    expect(post_form(MANAGE,restore,RAW_STAFF),303)
    assert expect(request(media),200)[2]==data

    trash,_=archive_preview("trash",shared)
    expect(post_form(MANAGE,trash,RAW_STAFF),303)
    expect(request(media),404)
    main = text(expect(request(ARCHIVE,session=RAW_STAFF),200)).split('<details class="attachment-trash"',1)[0]
    assert f'id="allegato-{shared}"' in main and "Immagine non disponibile" in main
    # Reactivate an inactive detached identity without changing its ID.
    html=text(expect(request(replace,session=RAW_STAFF),200))
    upload_fields=fields(html,"csrf","confirmation")
    expect(upload(replace,RAW_STAFF,upload_fields["csrf"],"shared.png",blue,confirmation=upload_fields["confirmation"]),303)
    assert expect(request(media),200)[2]==blue
    own_restore,_=archive_preview("restore",own_tid)
    expect(post_form(MANAGE,own_restore,RAW_STAFF),303)
    assert expect(request(own_url),200)[2]==blue
    main,trash_html = text(expect(request(ARCHIVE,session=RAW_STAFF),200)).split('<details class="attachment-trash"',1)
    assert f'id="allegato-{own}"' in main and "own.png" not in trash_html
    # After an unused image is fully purged, it disappears from the UI
    # but its immutable identity and original filename remain reserved.
    own_trash,_=archive_preview("trash",own)
    expect(post_form(MANAGE,own_trash,RAW_STAFF),303)
    own_new_tid=db.execute("SELECT id FROM attachment_trash WHERE storage_key=?",(own_key,)).fetchone()[0]
    own_purge,_=archive_preview("purge",own_new_tid,RAW_ADMIN)
    expect(post_form(MANAGE,own_purge,RAW_ADMIN),303)
    assert "own.png" not in text(expect(request(ARCHIVE,session=RAW_STAFF),200))
    assert db.execute("SELECT id,file_name,active_storage_key FROM attachments WHERE id=?",(own,)).fetchone()==(own,"own.png",None)
    assert not (storage/own_key).exists()
    expect(request(own_url),404)
    purge,_=archive_preview("purge",pending_id,RAW_ADMIN)
    expect(post_form(MANAGE,purge,RAW_ADMIN),303)
    assert not (storage/pending_key).exists()
    assert expect(request(media),200)[2]==blue

    # Staff may delete a page already in the page trash too; its unrelated
    # reference is removed without touching the detached active image.
    retained,_=delete_preview("/~elimina/Retained",RAW_ADMIN)
    expect(post_form("/~elimina/Retained",retained,RAW_ADMIN),303)
    expect(request("/Retained"),404)
    assert expect(request(media),200)[2]==blue
    assert db.execute("PRAGMA integrity_check").fetchall()==[("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall()==[]
    print("PASS: old IDs/forms rejected, archive replace/reactivate/trash/restore/purge scoped to detached identities, deletion of a trashed page")


if __name__=="__main__":
    run_with_server(case)
