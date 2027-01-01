-- Audit the maintenance settings independently of emergency moderation.
-- This migration does not change the current settings or the lock trigger.
CREATE TABLE admin_maintenance_changes (
    id INTEGER PRIMARY KEY,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    old_enabled INTEGER NOT NULL CHECK (old_enabled IN (0,1)),
    new_enabled INTEGER NOT NULL CHECK (new_enabled IN (0,1)),
    old_message TEXT NOT NULL CHECK (typeof(old_message) = 'text'
        AND length(trim(old_message)) BETWEEN 1 AND 2000
        AND length(old_message) <= 2000 AND instr(old_message,char(0)) = 0),
    new_message TEXT NOT NULL CHECK (typeof(new_message) = 'text'
        AND length(trim(new_message)) BETWEEN 1 AND 2000
        AND length(new_message) <= 2000 AND instr(new_message,char(0)) = 0),
    reason TEXT CHECK (reason IS NULL OR (
        typeof(reason) = 'text' AND length(trim(reason)) BETWEEN 1 AND 250
        AND instr(reason,char(10)) = 0 AND instr(reason,char(13)) = 0
    )),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (old_enabled <> new_enabled OR old_message <> new_message)
);
CREATE INDEX admin_maintenance_changes_recent_idx ON admin_maintenance_changes(created_at DESC,id DESC);
