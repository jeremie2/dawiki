"""Admin-only account details and history. Build first; stop normal server."""
import re

from attachments_http import main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN, expect, request, text
from admin_panel_http import checked, directory, USERS


def case(db, _storage):
    url = USERS + "/1"
    for session, status in ((None, 303), (RAW_USER, 403), (RAW_STAFF, 403), ("f" * 64, 303)):
        response = checked(url, session, status)
        assert "testuser@example.invalid" not in text(response)
    checked(USERS + "/999999", status=404)
    checked(url + "?page=0", status=400)
    checked(url + "?page=invalid", status=400)
    checked(url + "?page=2", status=404)
    assert 'href="/~admin/utenti/1">testuser</a>' in directory()
    assert "testuser@example.invalid" not in directory()

    # Real revisions of different kinds, one page renamed to a Unicode path.
    db.execute("UPDATE users SET password_hash='sensitive-test-hash' WHERE id=1")
    db.execute("UPDATE pages SET path='Hardware/Video/Unità' WHERE id=1")
    db.execute("UPDATE page_revisions SET author_id=2 WHERE page_id=1 AND revision_number=1")
    events = ["content", "attachment", "trash", "restore", "rename"]
    for number, kind in enumerate(events, 2):
        db.execute("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id,created_at,revision_kind,comment)
            VALUES(1,?,'Amd','',1,'2090-01-01 00:00:00',?,?)""",
                   (number, kind, "test-comment-" + str(number)))
    db.commit()

    result = checked(url)
    body = text(result)
    assert "testuser@example.invalid" in body
    assert "sensitive-test-hash" not in body and RAW_USER not in body
    assert "teststaff@example.invalid" not in body
    for label in ("Creazione pagina", "Modifica contenuto", "Allegati", "Pagina cestinata",
                  "Pagina ripristinata dal cestino", "Pagina rinominata"):
        assert label in body, label
    assert "Contributi 1–8 di 8" in body
    assert body.index("test-comment-6") < body.index("test-comment-2")
    path = "/Hardware/Video/Unit%C3%A0"
    assert f'href="/~revisione/2{path}"' in body
    assert f'href="/~diff{path}?old=1&new=2"' in body
    expect(request(f"/~revisione/2{path}", session=RAW_ADMIN), 200)
    expect(request(f"/~diff{path}?old=1&new=2", session=RAW_ADMIN), 200)
    assert "Nessun contributo presente nello storico" in text(checked(USERS + "/3"))
    print("PASS: authorization, account metadata, link from directory, revision types and actual encoded revision/diff routes")

    db.executemany("""INSERT INTO page_revisions(page_id,revision_number,title,markdown,author_id,created_at)
        VALUES(1,?,'Amd','',1,'2090-01-01 00:00:00')""", [(n,) for n in range(7, 57)])
    db.commit()
    first = text(checked(url))
    second = text(checked(url + "?page=2"))
    assert "Contributi 1–50 di 58" in first and "Contributi 51–58 di 58" in second
    pattern = r'href="(/~revisione/[^"]+)"'
    first_links, second_links = re.findall(pattern, first), re.findall(pattern, second)
    assert len(first_links) == 50 and len(second_links) == 8
    assert not set(first_links).intersection(second_links)
    assert "Successivi" in first and "Precedenti" in second
    assert f'href="{url}?page=2"' in first and f'href="{url}?page=1"' in second
    checked(url + "?page=3", status=404)
    db.execute("UPDATE users SET role='staff' WHERE id=3")
    db.commit()
    checked(url, RAW_ADMIN, 403)
    db.execute("UPDATE users SET role='admin' WHERE id=3")
    db.execute("UPDATE user_sessions SET expires_at='2000-01-01 00:00:00' WHERE user_id=3")
    db.commit()
    checked(url, RAW_ADMIN, 303)
    print("PASS: pagination with no duplicated revisions, live role and expiry checks")


if __name__ == "__main__":
    run_with_server(case)
