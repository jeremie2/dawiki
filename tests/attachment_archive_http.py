"""Four-section attachment view and staff archive smoke test.
Build first; stop normal server. The detachment fixture modifies only the
disposable test database, because this step does not expose page deletion.
"""
from attachments_http import (
    main as run_with_server, PAGE, LIST, RAW_USER, RAW_STAFF, RAW_ADMIN,
    request, expect, text, csrf_for, upload, png, api,
)
from page_rename_http import create_page

ARCHIVE = "/~archivio-allegati"
CONSUMER = "/Consumer"
CONSUMER_LIST = "/~allegati" + CONSUMER


def case(db, storage):
    image = png((255, 0, 0))
    token = csrf_for(LIST, RAW_USER)
    expect(upload(LIST, RAW_USER, token, "shared.png", image), 303)
    aid, key = db.execute("SELECT id,active_storage_key FROM attachments WHERE owner_page_id=1").fetchone()
    public_url = f"/~media/{aid}/shared.png"
    expect(create_page(CONSUMER, f"![shared]({public_url})\n\n"
                                  f"![wrong](/~media/{aid}/wrong.png)\n\n"
                                  "![unknown](/~media/99999/unknown.png)"), 200)
    expect(upload(CONSUMER_LIST, RAW_USER, csrf_for(CONSUMER_LIST, RAW_USER), "local.png", image),303)
    local_id = db.execute("SELECT a.id FROM attachments a JOIN pages p ON p.id=a.owner_page_id WHERE p.path='Consumer'").fetchone()[0]
    for session in (None, RAW_USER, RAW_STAFF):
        html = text(expect(request(CONSUMER_LIST, session=session),200))
        for heading in ("Immagini collegate alla pagina","Immagini di altre pagine","Immagini scollegate"):
            assert heading in html
        assert LIST + f"#allegato-{aid}" in html
        assert f'id="allegato-{local_id}"' in html
        assert "Riferimenti a immagini non disponibili" in html
        assert "wrong.png" in html and "unknown.png" in html
        assert key not in html
    assert f'id="allegato-{aid}"' in text(expect(request(LIST),200))
    assert "Cestino (" in text(expect(request(CONSUMER_LIST,session=RAW_USER),200))
    assert "Cestino (" not in text(expect(request(CONSUMER_LIST),200))
    assert [row["id"] for row in api(request(CONSUMER_LIST+"?format=json",session=RAW_USER))["attachments"]] == [local_id]
    expect(request(ARCHIVE),303)
    expect(request(ARCHIVE,session=RAW_USER),403)
    assert "Nessuna immagine scollegata attiva o ancora utilizzata" in text(expect(request(ARCHIVE,session=RAW_STAFF),200))
    print("PASS: public and editor inventory, owner anchor, missing references, own-only JSON and archive permissions")

    former = "Old/PrivateOrigin"
    # Direct SQL only in this throwaway fixture: simulate Step 3B's outcome.
    db.execute("""UPDATE attachments SET owner_page_id=NULL,detached_from_path=?,
                  detached_at=CURRENT_TIMESTAMP,detached_by=2 WHERE id=?""",(former,aid))
    trash_key = "a"*64 if key != "a"*64 else "b"*64
    (storage / trash_key).write_bytes(image)
    trash_id = db.execute("""INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at)
                            VALUES(?,?,'image/png',?,CURRENT_TIMESTAMP)""",(aid,trash_key,len(image))).lastrowid
    db.commit()
    assert expect(request(public_url),200)[2] == image
    assert (storage / key).read_bytes() == image
    for session in (None,RAW_USER):
        html = text(expect(request(CONSUMER_LIST,session=session),200))
        assert public_url in html and "Pagina di origine eliminata." in html
        assert ARCHIVE not in html and former not in html
        assert f"/~media-cestino/{trash_id}" not in html
        expect(request(f"/~media-cestino/{trash_id}",session=session),404)
    for session in (RAW_STAFF,RAW_ADMIN):
        html = text(expect(request(CONSUMER_LIST,session=session),200))
        assert ARCHIVE+f"#allegato-{aid}" in html and former in html
        html = text(expect(request(ARCHIVE,session=session),200))
        assert f'id="allegato-{aid}"' in html and former in html and CONSUMER in html
        assert public_url in html and trash_key not in html and key not in html
        assert expect(request(f"/~media-cestino/{trash_id}",session=session),200)[2] == image
        expect(request(f"/~gestione-allegati{CONSUMER}?action=trash&id={aid}",session=session),409)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: same public URL and blob after detachment, local archive link, private provenance and trash, no owner-route mutation")


if __name__ == "__main__":
    run_with_server(case)
