-- Trust is already stored independently of role and sanctions.
-- This additive migration records each actual administrative change.
CREATE TABLE admin_trust_changes (
    id INTEGER PRIMARY KEY,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    target_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    old_trusted INTEGER NOT NULL CHECK (old_trusted IN (0, 1)),
    new_trusted INTEGER NOT NULL CHECK (new_trusted IN (0, 1)),
    reason TEXT CHECK (reason IS NULL OR (
        typeof(reason) = 'text' AND length(trim(reason)) BETWEEN 1 AND 250
        AND instr(reason, char(10)) = 0 AND instr(reason, char(13)) = 0
    )),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (actor_id <> target_id),
    CHECK (old_trusted <> new_trusted)
);
CREATE INDEX admin_trust_changes_recent_idx ON admin_trust_changes(created_at DESC, id DESC);
