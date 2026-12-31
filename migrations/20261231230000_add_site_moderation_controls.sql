-- Keep the existing policy views and all identities intact. A version
-- invalidates an administrative form even after an A -> B -> A transition.
ALTER TABLE wiki_moderation_settings ADD COLUMN version INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(version) = 'integer' AND version >= 0);
ALTER TABLE wiki_moderation_settings ADD COLUMN public_notice TEXT NOT NULL DEFAULT ''
    CHECK (typeof(public_notice) = 'text' AND length(public_notice) <= 500
        AND instr(public_notice, char(10)) = 0 AND instr(public_notice, char(13)) = 0);

CREATE TABLE admin_site_moderation_changes (
    id INTEGER PRIMARY KEY,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    old_level INTEGER NOT NULL CHECK (old_level IN (0,1,2,3)),
    new_level INTEGER NOT NULL CHECK (new_level IN (0,1,2,3)),
    old_registration INTEGER NOT NULL CHECK (old_registration IN (0,1)),
    new_registration INTEGER NOT NULL CHECK (new_registration IN (0,1)),
    old_notice TEXT NOT NULL CHECK (length(old_notice) <= 500),
    new_notice TEXT NOT NULL CHECK (length(new_notice) <= 500),
    reason TEXT CHECK (reason IS NULL OR (
        typeof(reason) = 'text' AND length(trim(reason)) BETWEEN 1 AND 250
        AND instr(reason, char(10)) = 0 AND instr(reason, char(13)) = 0
    )),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (old_level <> new_level OR old_registration <> new_registration OR old_notice <> new_notice)
);
CREATE INDEX admin_site_moderation_changes_recent_idx ON admin_site_moderation_changes(created_at DESC,id DESC);
