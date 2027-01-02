"""Role-sensitive action menu test. Build first; stop normal server."""
import re
from attachments_http import (
    main as run_with_server, request, expect, text, RAW_USER, RAW_STAFF, RAW_ADMIN,
)

PAGE = "/Hardware/Video/Amd"


def menu(path, session=None):
    body = text(expect(request(path, session=session), 200))
    match = re.search(r'<nav class="page-actions"[^>]*>(.*?)</nav>', body, re.S)
    assert match, "Missing action menu"
    content = match.group(1)
    extra = re.search(r'<details class="page-actions-extra">(.*?)</details>', content, re.S)
    if extra:
        assert "<summary>Altre azioni</summary>" in extra.group(1)
        ordinary = content[:extra.start()] + content[extra.end():]
        privileged = extra.group(1)
        assert not content[extra.end():].strip(), "Administrative commands are last"
    else:
        ordinary, privileged = content, None

    def links(fragment):
        return re.findall(r'<a href="([^"]+)"', fragment)

    groups = re.findall(r'<div class="page-actions-group page-actions-(primary|navigation|create)">(.*?)</div>', ordinary, re.S)
    assert [name for name, _ in groups] == (["primary", "navigation", "create"] if session else ["primary", "navigation"])
    assert 'href="/~cestino">Cestino pagine</a>' in ordinary
    assert "Cestino delle pagine" not in ordinary
    return links(ordinary), links(privileged) if privileged else None


def case(db, _storage):
    common = ["/~sorgente" + PAGE, "/~allegati" + PAGE]
    guest, extra = menu(PAGE)
    assert extra is None
    assert "/~login" in guest
    assert "/~nuova" not in guest

    ordinary, extra = menu(PAGE, RAW_USER)
    assert extra is None
    assert "/~modifica" + PAGE in ordinary
    assert "/~nuova" in ordinary
    assert all(url in ordinary for url in common + ["/~categorie", "/~cestino", "/ModificheRecenti"])
    assert ordinary[:4] == ["/~sorgente" + PAGE, "/~modifica" + PAGE, "/~allegati" + PAGE, "/~storico" + PAGE]
    assert ordinary[4].startswith("/~ricerca?"), ordinary
    assert ordinary[5:] == ["/~categorie", "/ModificheRecenti", "/~cestino", "/~nuova"], ordinary

    global_actions = ["/~gestione-categorie", "/~redirect", "/~archivio-allegati"]
    page_actions = [
        "/~visibilita" + PAGE,
        "/~protezione" + PAGE,
        "/~rinomina" + PAGE,
        "/~stato-pagina" + PAGE,
        "/~elimina" + PAGE,
    ]
    for session in (RAW_STAFF, RAW_ADMIN):
        privileged_common, privileged = menu(PAGE, session)
        assert ordinary == privileged_common
        assert privileged == page_actions + global_actions
        # Service pages have global commands but no page lifecycle actions.
        service_common, service_privileged = menu("/~ricerca", session)
        assert service_privileged == global_actions
        assert "/~nuova" in service_common

    for session in (None, RAW_USER):
        assert menu("/~ricerca", session)[1] is None
        # Direct URL authorization is unchanged.
        expect(request("/~gestione-categorie", session=session), 303 if session is None else 403)

    db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP WHERE path=?", (PAGE[1:],))
    db.commit()
    assert menu(PAGE, RAW_USER)[1] is None
    trashed = text(expect(request(PAGE, session=RAW_ADMIN), 200))
    assert "Ripristina pagina dal cestino" in trashed
    assert "/~stato-pagina" + PAGE in menu(PAGE, RAW_ADMIN)[1]

    print("PASS: common actions, collapsed staff/admin submenu, service and trash pages, authorization")


if __name__ == "__main__":
    run_with_server(case)
