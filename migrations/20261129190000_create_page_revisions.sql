CREATE TABLE page_revisions (
    id INTEGER PRIMARY KEY,
    page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    revision_number INTEGER NOT NULL CHECK (revision_number > 0),
    title TEXT NOT NULL,
    markdown TEXT NOT NULL,
    author_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (page_id, revision_number)
);

-- Existing pages have no recorded author or earlier history.
INSERT INTO page_revisions (page_id, revision_number, title, markdown, created_at)
SELECT id, 1, title, markdown, updated_at FROM pages;
