-- A trashed page keeps its identity, content, metadata and attachments.
ALTER TABLE pages ADD COLUMN trashed_at TEXT
    CHECK (trashed_at IS NULL OR (typeof(trashed_at) = 'text' AND datetime(trashed_at) IS trashed_at));
ALTER TABLE pages ADD COLUMN trashed_by INTEGER REFERENCES users(id) ON DELETE SET NULL
    CHECK (trashed_by IS NULL OR trashed_at IS NOT NULL);
ALTER TABLE pages ADD COLUMN trash_reason TEXT
    CHECK (trash_reason IS NULL OR (
        trashed_at IS NOT NULL AND typeof(trash_reason) = 'text'
        AND length(trim(trash_reason)) BETWEEN 1 AND 250
        AND instr(trash_reason, char(10)) = 0 AND instr(trash_reason, char(13)) = 0
    ));
-- One derived predicate for all write permissions. Do not change is_protected.
ALTER TABLE pages ADD COLUMN write_restricted INTEGER
    GENERATED ALWAYS AS (is_protected <> 0 OR trashed_at IS NOT NULL) VIRTUAL;

CREATE INDEX pages_trash_idx ON pages(trashed_at DESC, id DESC) WHERE trashed_at IS NOT NULL;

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
        CHECK (revision_kind IN ('content', 'attachment', 'trash', 'restore')),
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
