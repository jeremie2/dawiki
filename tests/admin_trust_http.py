"""Real individual and bulk trust forms. Build first; stop normal server."""
import hashlib
import re
from urllib.parse import urlencode

from attachments_http import main as run_with_server, RAW_USER, RAW_STAFF, RAW_ADMIN, request, expect, text
from admin_panel_http import checked, directory, nicknames, USERS
from admin_moderation_http import form as sanction_form, sanction

TRUST = USERS + "/fiducia"
TOKEN = hashlib.sha256(f"admin-trust:{RAW_ADMIN}".encode()).hexdigest()


def submit(selected, value, status, session=RAW_ADMIN, view="list", csrf=TOKEN, reason="", path=TRUST, extra=()):
    fields = [("csrf",csrf),("new_trusted",value),("view",view),("reason",reason)]
    fields += [("selected",v) for v in selected]
    fields += list(extra)
    response = expect(request(path, "POST", urlencode(fields).encode(),
                              {"Content-Type":"application/x-www-form-urlencoded"}, session), status)
    assert response[1]["Cache-Control"] == "no-store"
    return response


def detail_fields(id):
    body = text(checked(f"{USERS}/{id}"))
    match = re.search(r'<form method="post" action="/~admin/utenti/fiducia">(.*?)</form>', body, re.S)
    assert match
    return {name: re.search(r'name="' + name + r'" value="([^"]+)"', match.group(1)).group(1)
            for name in ("selected","csrf","new_trusted","view")}


def case(db, _storage):
    def states():
        return db.execute("SELECT id,is_trusted,moderation_version FROM users ORDER BY id").fetchall()

    def logs():
        return db.execute("SELECT target_id,old_trusted,new_trusted,reason FROM admin_trust_changes ORDER BY id").fetchall()

    page = directory()
    assert re.findall(r'name="selected" value="([^"]+)"',page) == ["2:0","1:0"]
    assert f'name="csrf" value="{TOKEN}"' in page
    assert "/fiducia" not in text(checked(USERS+"/3"))
    assert detail_fields(1) == dict(selected="1:0",csrf=TOKEN,new_trusted="1",view="detail")
    before = states()
    submit(["1:0"], "1", 401, None)
    submit(["1:0"], "1", 403, RAW_USER)
    submit(["1:0"], "1", 403, RAW_STAFF)
    submit(["1:0"], "1", 403, csrf="bad")
    submit(["1:0","3:0"], "1", 403)
    submit(["1:0","999:0"], "1", 404)
    submit(["1:0","2:99"], "1", 409)
    submit(["1:0","1:0"], "1", 400)
    submit(["1:0"], "1", 400, extra=[("new_trusted","0")])
    submit([], "1", 400)
    submit(["1:-1"], "1", 400)
    submit([f"{n}:0" for n in range(1,52)],"1",400)
    submit(["1:0","2:0"],"1",400,view="detail")
    submit(["1:0"],"1",400,reason="a"*251)
    assert states() == before and not logs()

    db.execute("""CREATE TRIGGER fail_trust BEFORE INSERT ON admin_trust_changes WHEN NEW.target_id=2
        BEGIN SELECT RAISE(ABORT,'test rollback'); END""")
    db.commit()
    submit(["1:0","2:0"],"1",500)
    assert states() == before and not logs()
    db.execute("DROP TRIGGER fail_trust")
    db.commit()
    print("PASS: live admin, CSRF, strict and bounded form, atomic stale/forbidden/error rollback")

    old_sanction = sanction_form(1)
    result = submit(["1:0"],"1",303,view="detail",reason="Known <b>editor</b>")
    assert result[1]["Location"] == USERS+"/1"
    assert detail_fields(1)["new_trusted"] == "0"
    assert nicknames(directory(trust="1")) == ["testuser"]
    assert nicknames(directory(trust="0")) == ["testadmin","teststaff"]
    sanction(1,dict(old_sanction,action="block"),409)
    submit(["1:0"],"0",409)
    # Mixing a current no-op and a real change writes only the latter.
    result = submit(["1:1","2:0"],"1",303,path=TRUST+"?trust=0&sort=nickname&direction=desc")
    assert result[1]["Location"] == USERS+"?q=&role=&trust=0&status=&sort=nickname&direction=desc&page=1"
    assert logs() == [(1,0,1,"Known <b>editor</b>"),(2,0,1,None)]
    submit(["1:1","2:1"],"1",409)
    assert nicknames(directory(trust="1",sort="nickname")) == ["teststaff","testuser"]
    log = checked("/~admin/registro")
    assert "Fiducia assegnata" in text(log) and b"Known <b>editor</b>" not in log[2]
    print("PASS: real forms, filtered redirect, audit escaping, no-op targets and version interlock")

    sanction(1,dict(sanction_form(1),action="suspend",days=1),303)
    assert nicknames(directory(trust="1",status="suspended")) == ["testuser"]
    submit(["1:2"],"0",303)
    submit(["1:3"],"1",303)
    assert nicknames(directory(trust="1",status="suspended")) == ["testuser"]
    expect(request("/~profilo",session=RAW_USER),303)
    # Trust is not a role or sanction. Expired suspensions are listed active.
    db.execute("UPDATE users SET suspended_until='2000-01-01 00:00:00' WHERE id=1")
    db.commit()
    assert nicknames(directory(trust="1",status="active",role="user")) == ["testuser"]
    assert nicknames(directory(status="suspended")) == []
    db.execute("UPDATE users SET role='user' WHERE id=2")
    db.commit()
    assert nicknames(directory(trust="1",role="user")) == ["teststaff","testuser"]
    assert "Fiducia revocata" in text(checked("/~admin/registro"))
    db.execute("UPDATE users SET role='staff' WHERE id=3")
    db.commit()
    submit(["2:1"],"0",403)
    assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS: effective suspension, trust independent of role and sanction, live demotion, integrity")


if __name__ == "__main__":
    run_with_server(case)
