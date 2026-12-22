"""Real search and page-action smoke test. Build first; stop normal server."""
import re
from urllib.parse import urlencode, quote

from attachments_http import main as run_with_server, request, expect, text, RAW_STAFF

SEARCH = "/~ricerca"


def result(**params):
    return text(expect(request(SEARCH + "?" + urlencode(params)), 200))


def links(body):
    found = re.search(r'<section class="wiki-search-results"[^>]*>(.*?)</section>', body, re.S)
    return re.findall(r'<li><a href="([^"]+)">', found.group(1)) if found else []


def case(db, _storage):
    initial = text(expect(request(SEARCH), 200))
    assert "Versione Ubuntu" in initial and "Categoria" in initial
    assert "Sottopagine" in initial and "Versioni precedenti" in initial
    assert "Accedi per modificare" not in initial and links(initial) == []
    assert 'href="/~ricerca"' in text(expect(request("/Hardware/Video/Amd"), 200))

    hw = db.execute("SELECT id FROM categories WHERE name='Hardware'").fetchone()[0]
    review = db.execute("SELECT id FROM categories WHERE name='DaRevisionare'").fetchone()[0]
    db.executemany("INSERT INTO pages(path,title,markdown) VALUES(?,?,?)", [
        ("Hardware/Video", "Video", "Indice"),
        ("Hardware/Video/Nvidia", "Schede Nvidia", "driver"),
        ("Hardware/Video/Nvidia/Problemi", "Problemi", "driver"),
        ("Hardware/Video/Unità", "Unità", "100%"),
        ("Hardware/Video/Cestinata", "Cestinata", "driver"),
        ("Hardware/VideoCard", "VideoCard", "driver"),
        ("SenzaMadre/Figlia", "Figlia", "test"),
    ])
    db.execute("UPDATE pages SET markdown='driver 100%' WHERE id=1")
    db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP WHERE path='Hardware/Video/Cestinata'")
    db.execute("INSERT INTO page_redirects(source_path,target_page_id) VALUES('Hardware/Video/Alias',1)")
    for path in ("Hardware/Video/Amd", "Hardware/Video/Nvidia", "Hardware/Video/Cestinata"):
        db.execute("INSERT INTO page_categories SELECT id,? FROM pages WHERE path=?", (hw,path))
        db.execute("INSERT INTO page_ubuntu_releases SELECT id,'24.04' FROM pages WHERE path=?", (path,))
    db.execute("INSERT INTO page_categories VALUES(1,?)", (review,))
    db.commit()

    amd = "/Hardware/Video/Amd"
    nvidia = "/Hardware/Video/Nvidia"
    expected = [amd,nvidia,nvidia + "/Problemi",quote("/Hardware/Video/Unità",safe="/")]
    assert links(result(q="nViDiA", mode="title")) == [nvidia,nvidia+"/Problemi"]
    assert links(result(q="%", mode="text")) == [amd,expected[-1]]
    assert links(result(version="24.04")) == [amd,nvidia]
    assert links(result(category=hw)) == [amd,nvidia]
    assert links(result(q="driver",mode="text",category=review,version="24.04")) == [amd]
    filtered = result(q=" /Hardware//Video/ ",mode="subpages")
    assert links(filtered) == expected
    assert 'name="q" value="Hardware/Video"' in filtered
    assert links(result(q="SenzaMadre",mode="subpages")) == ["/SenzaMadre/Figlia"]
    page = text(expect(request("/Hardware/Video"),200))
    action = re.search(r'<a href="([^"]+)">Sottopagine</a>', page).group(1)
    assert links(text(expect(request(action),200))) == expected
    assert links(text(expect(request(action, session=RAW_STAFF),200))) == expected
    assert "Nessun risultato" in result(q="xxxxxxxx")
    for params in ({"mode":"bad"}, {"version":"999.99"}, {"category":"9999"}, {"page":"0"}, {"mode":"subpages","q":"Hardware/../Video"}):
        expect(request(SEARCH+"?"+urlencode(params)),400)
    # Check escaped HTML in the actual response rather than unescaping it first.
    response = expect(request(SEARCH+"?"+urlencode({"q":'<script>alert(1)</script>'})),200)
    assert b'<script>alert(1)</script>' not in response[2]

    db.executemany("INSERT INTO pages(path,title,markdown) VALUES(?,?,?)",
                   [(f"Mass/{i:03}", str(i), "") for i in range(55)])
    db.commit()
    first = result(q="Mass", mode="subpages")
    next_url = re.search(r'<a href="([^"]+)">Successivi »</a>', first).group(1)
    assert len(links(first)) == 50
    second = text(expect(request(next_url),200))
    assert links(second) == [f"/Mass/{i:03}" for i in range(50,55)]
    assert "Precedenti" in second and "Successivi" not in second
    print("PASS: public search, current metadata filters, recursive action, escaped output, validation and pagination")


if __name__ == "__main__":
    run_with_server(case)
