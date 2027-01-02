-- Existing pages stay public. Visibility is independent of protection and lifecycle.
ALTER TABLE pages ADD COLUMN is_hidden INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(is_hidden) = 'integer' AND is_hidden IN (0,1));

-- Keep the existing generated column and all historical migrations intact.
ALTER TABLE pages ADD COLUMN effective_write_restricted INTEGER
    GENERATED ALWAYS AS (write_restricted <> 0 OR is_hidden <> 0) VIRTUAL;

ALTER TABLE pages ADD COLUMN visibility_version INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(visibility_version) = 'integer' AND visibility_version >= 0);

-- Invalidate stale forms even if the visibility flag changes A -> B -> A.
-- The web operation handles lock revocation and audit in its write transaction.
CREATE TRIGGER pages_visibility_version
AFTER UPDATE OF is_hidden ON pages
WHEN OLD.is_hidden <> NEW.is_hidden
BEGIN
    UPDATE pages SET visibility_version=visibility_version+1 WHERE id=NEW.id;
END;

-- Retain the historical page path even after rename or definitive deletion.
CREATE TABLE page_visibility_changes (
    id INTEGER PRIMARY KEY,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    page_id INTEGER REFERENCES pages(id) ON DELETE SET NULL,
    page_path TEXT NOT NULL CHECK (typeof(page_path) = 'text' AND length(page_path) BETWEEN 1 AND 255),
    old_hidden INTEGER NOT NULL CHECK (old_hidden IN (0,1)),
    new_hidden INTEGER NOT NULL CHECK (new_hidden IN (0,1)),
    reason TEXT CHECK (reason IS NULL OR (
        typeof(reason) = 'text' AND length(trim(reason)) BETWEEN 1 AND 250
        AND instr(reason,char(10)) = 0 AND instr(reason,char(13)) = 0
    )),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (old_hidden <> new_hidden)
);
CREATE INDEX page_visibility_changes_recent_idx ON page_visibility_changes(created_at DESC,id DESC);
CREATE INDEX page_visibility_changes_page_idx ON page_visibility_changes(page_id);
