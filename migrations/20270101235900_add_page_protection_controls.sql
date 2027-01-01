-- Keep existing protection, content, revision history and edit leases intact.
ALTER TABLE pages ADD COLUMN protection_version INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(protection_version) = 'integer' AND protection_version >= 0);

-- Invalidate stale forms even if the existing SQL flag changes A -> B -> A.
-- The web operation handles lock revocation and audit in its write transaction.
CREATE TRIGGER pages_protection_version
AFTER UPDATE OF is_protected ON pages
WHEN OLD.is_protected <> NEW.is_protected
BEGIN
    UPDATE pages SET protection_version=protection_version+1 WHERE id=NEW.id;
END;

-- Retain the historical page path even after rename or definitive deletion.
CREATE TABLE page_protection_changes (
    id INTEGER PRIMARY KEY,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    page_id INTEGER REFERENCES pages(id) ON DELETE SET NULL,
    page_path TEXT NOT NULL CHECK (typeof(page_path) = 'text' AND length(page_path) BETWEEN 1 AND 255),
    old_protected INTEGER NOT NULL CHECK (old_protected IN (0,1)),
    new_protected INTEGER NOT NULL CHECK (new_protected IN (0,1)),
    reason TEXT CHECK (reason IS NULL OR (
        typeof(reason) = 'text' AND length(trim(reason)) BETWEEN 1 AND 250
        AND instr(reason,char(10)) = 0 AND instr(reason,char(13)) = 0
    )),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (old_protected <> new_protected)
);
CREATE INDEX page_protection_changes_recent_idx ON page_protection_changes(created_at DESC,id DESC);
CREATE INDEX page_protection_changes_page_idx ON page_protection_changes(page_id);
