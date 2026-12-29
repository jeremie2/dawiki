-- Minimal administrative record of actual user/staff role changes.
-- Admin roles remain outside the web interface. Keep recorded identities
-- until a future account-retention policy explicitly handles this history.
CREATE TABLE admin_role_changes (
    id INTEGER PRIMARY KEY,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    target_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    old_role TEXT NOT NULL CHECK (old_role IN ('user', 'staff')),
    new_role TEXT NOT NULL CHECK (new_role IN ('user', 'staff')),
    reason TEXT CHECK (reason IS NULL OR (
        typeof(reason) = 'text' AND length(trim(reason)) BETWEEN 1 AND 250
        AND instr(reason, char(10)) = 0 AND instr(reason, char(13)) = 0
    )),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (actor_id <> target_id AND old_role <> new_role)
);
CREATE INDEX admin_role_changes_recent_idx ON admin_role_changes(created_at DESC, id DESC);
