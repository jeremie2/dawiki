"""Administrator directory and successful-login integration checks.

Build first with cargo build --locked and stop the normal server.
Uses the temporary database/storage of the existing HTTP runner.
"""
import re
from urllib.parse import urlencode

from attachments_http import (
    main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN,
    expect, request, text,
)
from page_lifecycle_http import post_form

DASHBOARD = "/~admin"
USERS = DASHBOARD + "/utenti"


def checked(path, session=RAW_ADMIN, status=200):
    response = expect(request(path, session=session), status)
    assert response[1]["Cache-Control"] == "no-store"
    return response


def directory(**params):
    return text(checked(USERS + "?" + urlencode(params)))


def nicknames(body):
    return re.findall(r'<td><a href="/~admin/utenti/\d+">([^<]+)</a></td>', body)


def case(db, _storage):
    for path in (DASHBOARD, USERS):
        assert checked(path, None, 303)[1]["Location"] == "/~login"
        checked(path, RAW_USER, 403)
        checked(path, RAW_STAFF, 403)
        checked(path, "f" * 64, 303)
    assert "Amministrazione" in text(checked(DASHBOARD))
    assert USERS in text(checked(DASHBOARD))
    for session, allowed in ((None, False), (RAW_USER, False), (RAW_STAFF, False), (RAW_ADMIN, True)):
        page = text(expect(request("/Hardware/Video/Amd", session=session), 200))
        assert ('href="/~admin"' in page) == allowed

    body = directory()
    assert nicknames(body) == ["testadmin", "teststaff", "testuser"]
    assert "Non registrato" in body
    assert "testuser@example.invalid" not in body
    assert nicknames(directory(q="TESTU")) == ["testuser"]
    assert nicknames(directory(role="staff")) == ["teststaff"]
    assert nicknames(directory(q="%", role="user")) == []
    assert nicknames(directory(sort="count", direction="desc"))[0] == "testuser"
    for sort in ("nickname", "role", "trust", "status", "created", "login", "activity", "count"):
        for direction in ("asc", "desc"):
            assert len(nicknames(directory(sort=sort, direction=direction))) == 3
    for params in ("sort=bad", "direction=bad", "role=bad", "trust=bad", "status=bad", "page=0", "page=bad", "q=" + "a" * 41):
        checked(USERS + "?" + params, status=400)
    checked(USERS + "?page=2", status=404)
    assert db.execute("SELECT COUNT(*) FROM users WHERE last_login_at IS NOT NULL").fetchone() == (0,)
    print("PASS: admin-only routes, navigation, no-store, private columns, filtering and sorting")

    db.executemany("INSERT INTO users(nickname,email) VALUES(?,?)",
                   [(f"fixture{i:03}", f"fixture{i}@example.invalid") for i in range(55)])
    db.commit()
    first, second = directory(q="fixture"), directory(q="fixture", page=2)
    assert len(nicknames(first)) == 50 and len(nicknames(second)) == 5
    assert len(set(nicknames(first) + nicknames(second))) == 55
    assert "Utenti 1–50 di 55" in first and "Utenti 51–55 di 55" in second
    assert "Successivi" in first and "Precedenti" in second
    print("PASS: real pagination with filtered totals")

    credentials = {"email": "logintest@example.invalid", "password": "valid-password-for-test"}
    expect(post_form("/~registrazione", dict(credentials, nickname="logintest"), None), 201)
    uid = db.execute("SELECT id FROM users WHERE nickname='logintest'").fetchone()[0]

    def login_state():
        return db.execute("SELECT last_login_at FROM users WHERE id=?", (uid,)).fetchone()[0]

    assert login_state() is None
    expect(post_form("/~login", dict(credentials, password="wrong-password"), None), 400)
    assert login_state() is None
    response = expect(post_form("/~login", credentials, None), 303)
    assert response[1]["Location"] == "/~profilo"
    cookie = re.search(r"dawiki_session=([a-f0-9]{64})", response[1]["Set-Cookie"]).group(1)
    first_login = login_state()
    assert first_login is not None
    expect(request("/~profilo", session=cookie), 200)
    assert login_state() == first_login
    expect(post_form("/~logout", {}, cookie), 303)
    assert login_state() == first_login
    assert db.execute("SELECT COUNT(*) FROM user_sessions WHERE user_id=?", (uid,)).fetchone() == (0,)
    # Set an older known value, then verify only a new successful login updates it.
    db.execute("UPDATE users SET last_login_at='2000-01-01 00:00:00' WHERE id=?", (uid,))
    db.commit()
    expect(post_form("/~login", dict(credentials, password="wrong-password"), None), 400)
    assert login_state() == "2000-01-01 00:00:00"
    expect(post_form("/~login", credentials, None), 303)
    assert login_state() > "2000-01-01 00:00:00"
    assert "Non registrato" not in directory(q="logintest")
    print("PASS: registration, failed and successful login, logout persistence, fresh login update")

    # Role changes in the database affect already-open sessions.
    db.execute("UPDATE users SET role='staff' WHERE id=3")
    db.commit()
    checked(DASHBOARD, RAW_ADMIN, 403)
    checked(USERS, RAW_ADMIN, 403)
    db.execute("UPDATE users SET role='admin' WHERE id=3")
    db.execute("UPDATE user_sessions SET expires_at='2000-01-01 00:00:00' WHERE user_id=3")
    db.commit()
    checked(DASHBOARD, RAW_ADMIN, 303)
    checked(USERS, RAW_ADMIN, 303)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: live privilege revocation and expiry")


if __name__ == "__main__":
    run_with_server(case)
