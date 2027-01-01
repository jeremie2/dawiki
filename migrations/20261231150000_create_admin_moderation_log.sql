-- Optimistic concurrency for administrative sanction forms, including
-- active -> blocked -> active transitions between rendering and submission.
ALTER TABLE users ADD COLUMN moderation_version INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(moderation_version) = 'integer' AND moderation_version >= 0);

CREATE TABLE admin_moderation_changes (
    id INTEGER PRIMARY KEY,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    target_id INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    old_state TEXT NOT NULL CHECK (old_state IN ('active', 'suspended', 'blocked')),
    old_suspended_until TEXT,
    new_state TEXT NOT NULL CHECK (new_state IN ('active', 'suspended', 'blocked')),
    new_suspended_until TEXT,
    reason TEXT CHECK (reason IS NULL OR (
        typeof(reason) = 'text' AND length(trim(reason)) BETWEEN 1 AND 250
        AND instr(reason, char(10)) = 0 AND instr(reason, char(13)) = 0
    )),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (actor_id <> target_id),
    CHECK (old_state <> new_state OR old_suspended_until IS NOT new_suspended_until),
    CHECK ((old_state = 'suspended' AND old_suspended_until IS NOT NULL
            AND datetime(old_suspended_until) IS old_suspended_until)
        OR (old_state <> 'suspended' AND old_suspended_until IS NULL)),
    CHECK ((new_state = 'suspended' AND new_suspended_until IS NOT NULL
            AND datetime(new_suspended_until) IS new_suspended_until)
        OR (new_state <> 'suspended' AND new_suspended_until IS NULL))
);
CREATE INDEX admin_moderation_changes_recent_idx ON admin_moderation_changes(created_at DESC, id DESC);
