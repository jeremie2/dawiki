-- An alias is not a wiki page. Its target is a stable page identity, never
-- another alias, so chains and cycles cannot arise.
CREATE TABLE page_redirects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_path TEXT NOT NULL UNIQUE CHECK (
        typeof(source_path) = 'text' AND length(source_path) BETWEEN 1 AND 255
        AND source_path = trim(source_path)
        AND substr(source_path,1,1) NOT IN ('/','~')
        AND substr(source_path,-1,1) <> '/'
        AND instr(source_path,'//') = 0 AND instr(source_path,char(0)) = 0
        AND source_path NOT IN ('Documentazione','ModificheRecenti','static')
        AND substr(source_path,1,7) <> 'static/'
    ),
    target_page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE RESTRICT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_by INTEGER REFERENCES users(id) ON DELETE SET NULL
);
CREATE INDEX page_redirects_target_idx ON page_redirects(target_page_id);

-- Both tables share one public path namespace. These triggers are a second
-- line of defence, even if an application preflight check is omitted.
CREATE TRIGGER page_redirects_path_insert BEFORE INSERT ON page_redirects
WHEN EXISTS(SELECT 1 FROM pages WHERE path=NEW.source_path)
BEGIN
    SELECT RAISE(ABORT, 'redirect source already a page');
END;
CREATE TRIGGER page_redirects_path_update BEFORE UPDATE OF source_path ON page_redirects
WHEN EXISTS(SELECT 1 FROM pages WHERE path=NEW.source_path)
BEGIN
    SELECT RAISE(ABORT, 'redirect source already a page');
END;
CREATE TRIGGER pages_redirect_path_insert BEFORE INSERT ON pages
WHEN EXISTS(SELECT 1 FROM page_redirects WHERE source_path=NEW.path)
BEGIN
    SELECT RAISE(ABORT, 'page path reserved by redirect');
END;
CREATE TRIGGER pages_redirect_path_update BEFORE UPDATE OF path ON pages
WHEN EXISTS(SELECT 1 FROM page_redirects WHERE source_path=NEW.path)
BEGIN
    SELECT RAISE(ABORT, 'page path reserved by redirect');
END;

-- SQLite cannot widen an existing CHECK constraint in place. Copy the
-- revision table AND its dependent release associations before dropping
-- either original table. Foreign keys remain enabled throughout.
CREATE TABLE page_revisions_new (
    id INTEGER PRIMARY KEY,
    page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    revision_number INTEGER NOT NULL CHECK (revision_number > 0),
    title TEXT NOT NULL,
    markdown TEXT NOT NULL,
    author_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    comment TEXT,
    forum_topic_id INTEGER
        CHECK (forum_topic_id IS NULL OR (typeof(forum_topic_id) = 'integer' AND forum_topic_id > 0)),
    revision_kind TEXT NOT NULL DEFAULT 'content'
        CHECK (revision_kind IN ('content', 'attachment', 'trash', 'restore', 'rename')),
    UNIQUE (page_id, revision_number)
);

INSERT INTO page_revisions_new
    (id,page_id,revision_number,title,markdown,author_id,created_at,comment,forum_topic_id,revision_kind)
SELECT id,page_id,revision_number,title,markdown,author_id,created_at,comment,forum_topic_id,revision_kind
FROM page_revisions;

CREATE TABLE page_revision_ubuntu_releases_new (
    revision_id INTEGER NOT NULL REFERENCES page_revisions_new(id) ON DELETE CASCADE,
    version TEXT NOT NULL REFERENCES ubuntu_releases(version) ON DELETE RESTRICT,
    PRIMARY KEY (revision_id, version)
);
INSERT INTO page_revision_ubuntu_releases_new(rowid,revision_id,version)
SELECT rowid,revision_id,version FROM page_revision_ubuntu_releases;

DROP TABLE page_revision_ubuntu_releases;
DROP TABLE page_revisions;
ALTER TABLE page_revisions_new RENAME TO page_revisions;
ALTER TABLE page_revision_ubuntu_releases_new RENAME TO page_revision_ubuntu_releases;

CREATE INDEX page_revisions_recent_idx ON page_revisions(created_at DESC, id DESC);
CREATE INDEX page_revision_ubuntu_releases_version_idx ON page_revision_ubuntu_releases(version);
