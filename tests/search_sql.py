"""Exercise the actual Rust search SQL using an isolated migrated SQLite DB."""
from attachment_archive_migrations import query
from category_migrations import MIGRATIONS, category
from metadata_migrations import apply, assert_integrity, database

SEARCH = query("src/routes/search.rs", "\n    SELECT p.path, p.title FROM pages p")


def paths(db, mode="title", q="", version="", cid=None, limit=51, offset=0, privileged=False):
    return [p for p, _ in db.execute(SEARCH, (mode, q, version, cid, limit, offset, privileged))]


def main():
    with database() as db:
        apply(db, MIGRATIONS)
        db.executemany("INSERT INTO pages(id,path,title,markdown,is_protected) VALUES(?,?,?,?,?)", [
            (1, "Hardware/Video", "Video", "Indice", 0),
            (2, "Hardware/Video/Amd", "Schede Radeon", "Driver 100% stabile", 0),
            (3, "Hardware/Video/Nvidia", "Nvidia", "driver nvidia", 1),
            (4, "Hardware/Video/Nvidia/Problemi", "Problemi", "driver", 0),
            (5, "Hardware/VideoCard", "VideoCard", "100X", 0),
            (6, "Hardware/Video/Cestinata", "Cestinata", "driver", 0),
            (7, "Hardware/Video/Unità", "Unità", "video_100", 0),
            (8, "SenzaMadre/Figlia", "Figlia", "Altro", 0),
            (9, "Hardware/Video/Nvidia/Problemi/Extra", "Extra", "Altro", 0),
            (10, "Hardware/Video_2/Figlia", "Figlia", "Altro", 0),
            (11, "Hardware/VideoX2/Figlia", "Figlia", "Altro", 0),
        ])
        db.execute("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP WHERE id=6")
        db.execute("INSERT INTO page_redirects(source_path,target_page_id) VALUES('Hardware/Video/Alias',2)")
        db.execute("INSERT INTO page_revisions (id,page_id,revision_number,title,markdown) VALUES(1,5,1,'Schede Radeon','driver')")
        hw = category(db, "Hardware")
        review = category(db, "DaRevisionare")
        db.executemany("INSERT INTO page_categories VALUES(?,?)", [(2,hw),(2,review),(3,hw),(6,hw)])
        db.execute("INSERT INTO page_revision_categories VALUES(1,?)", (hw,))
        db.executemany("INSERT INTO page_ubuntu_releases VALUES(?,?)", [(2,"24.04"),(3,"22.04"),(4,"24.04"),(6,"24.04"),(7,"4.10")])
        db.execute("INSERT INTO page_revision_ubuntu_releases VALUES(1,'24.04')")

        amd, nvidia, problemi, extra, unita = (
            "Hardware/Video/Amd", "Hardware/Video/Nvidia",
            "Hardware/Video/Nvidia/Problemi", "Hardware/Video/Nvidia/Problemi/Extra",
            "Hardware/Video/Unità",
        )
        assert paths(db, q="RAD EON") == []
        assert paths(db, q="radeon") == [amd]
        assert paths(db, q="VIDEO/AMD") == [amd]
        assert paths(db, "text", "DRIVER") == [amd,nvidia,problemi]
        assert paths(db, "text", "%") == [amd]
        assert paths(db, "text", "_") == [unita]
        assert paths(db, "text", "' OR 1=1 --") == []
        assert paths(db, version="24.04") == [amd,problemi]
        assert paths(db, version="4.10") == [unita]
        assert paths(db, cid=hw) == [amd,nvidia]
        assert paths(db, cid=review, version="24.04") == [amd]
        assert paths(db, "text", "driver", "24.04", hw) == [amd]
        assert paths(db, "text", "driver", "4.10", hw) == []
        print("PASS: title/path, Markdown, literal matches, current category/release and combined filters")

        assert paths(db, "subpages", "Hardware/Video") == [amd,nvidia,problemi,extra,unita]
        assert paths(db, "subpages", "Hardware/Video", "24.04") == [amd,problemi]
        assert paths(db, "subpages", "Hardware/Video", cid=review) == [amd]
        assert paths(db, "subpages", "SenzaMadre") == ["SenzaMadre/Figlia"]
        assert paths(db, "subpages", "Hardware/Video_2") == ["Hardware/Video_2/Figlia"]
        assert paths(db, "subpages", "hardware/video") == []
        assert paths(db, "subpages", "Hardware/Video", limit=2, offset=2) == [problemi,extra]
        print("PASS: recursive strict paths, missing parent, separator, literal underscore, stable pagination")
        db.execute("UPDATE pages SET is_hidden=1 WHERE id=2")
        assert paths(db, "text", "DRIVER") == [nvidia,problemi]
        assert paths(db, "text", "DRIVER", privileged=True) == [amd,nvidia,problemi]
        assert paths(db, "text", "driver", "24.04", hw) == []
        assert paths(db, q="radeon") == [amd]
        assert paths(db, "subpages", "Hardware/Video") == [amd,nvidia,problemi,extra,unita]
        assert paths(db, cid=review) == [amd]
        assert paths(db, "text", "", cid=review) == [amd]
        assert paths(db, "text", "driver", limit=1, offset=1) == [problemi]
        db.execute("UPDATE pages SET is_hidden=0 WHERE id=2")
        assert paths(db, "text", "DRIVER") == [amd,nvidia,problemi]
        print("PASS: hidden content excluded before pagination, public title/category/subpage searches unchanged")
        db.commit()
        assert_integrity(db)


if __name__ == "__main__":
    main()
