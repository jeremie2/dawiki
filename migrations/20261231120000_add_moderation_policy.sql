-- Additive migration: preserve every existing identity, session and revision.
-- The default policy reproduces the previous behavior.
ALTER TABLE users ADD COLUMN is_trusted INTEGER NOT NULL DEFAULT 0
    CHECK (is_trusted IN (0, 1));
ALTER TABLE users ADD COLUMN moderation_state TEXT NOT NULL DEFAULT 'active'
    CHECK (moderation_state IN ('active', 'suspended', 'blocked')
        AND (role <> 'admin' OR moderation_state = 'active'));
-- As with the other application timestamps, this value is UTC.
-- Only a suspension has a deadline; an indefinite block has none.
ALTER TABLE users ADD COLUMN suspended_until TEXT
    CHECK (
        (moderation_state = 'suspended' AND suspended_until IS NOT NULL
            AND typeof(suspended_until) = 'text'
            AND datetime(suspended_until) IS suspended_until)
        OR (moderation_state IN ('active', 'blocked') AND suspended_until IS NULL)
    );

CREATE TABLE wiki_moderation_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    emergency_level INTEGER NOT NULL DEFAULT 0 CHECK (emergency_level IN (0, 1, 2, 3)),
    public_registration_enabled INTEGER NOT NULL DEFAULT 1
        CHECK (public_registration_enabled IN (0, 1))
);
INSERT INTO wiki_moderation_settings (id) VALUES (1);

-- Keep the configured registration preference separate from the effective
-- state: closing registration during an emergency does not change it.
CREATE VIEW site_moderation_policy AS
SELECT emergency_level, public_registration_enabled,
       (emergency_level = 0 AND public_registration_enabled = 1) AS registration_allowed
FROM wiki_moderation_settings WHERE id = 1;

-- Single source of truth for the general contribution policy. In particular,
-- an expired suspension does not require a scheduled job or an UPDATE.
-- A missing settings row yields no user policy (fail closed).
-- This does not confer any page-specific or administrative privileges.
CREATE VIEW user_moderation_policy AS
WITH accounts AS (
    SELECT id AS user_id, role, is_trusted, moderation_state, suspended_until,
        CASE
            WHEN moderation_state = 'suspended' AND suspended_until <= CURRENT_TIMESTAMP THEN 'active'
            ELSE moderation_state
        END AS effective_state
    FROM users
)
SELECT a.user_id, a.role, a.is_trusted, a.moderation_state, a.suspended_until, a.effective_state,
    (a.effective_state = 'active') AS can_login,
    CASE
        WHEN a.effective_state <> 'active' THEN 0
        WHEN s.emergency_level = 0 THEN 1
        WHEN a.role = 'admin' THEN 1
        WHEN s.emergency_level IN (1, 2) AND a.role = 'staff' THEN 1
        WHEN s.emergency_level = 1 AND a.is_trusted = 1 THEN 1
        ELSE 0
    END AS can_contribute
FROM accounts a CROSS JOIN site_moderation_policy s;
