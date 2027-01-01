-- Independent of the configured emergency level and registration preference.
ALTER TABLE wiki_moderation_settings ADD COLUMN maintenance_enabled INTEGER NOT NULL DEFAULT 0
    CHECK (maintenance_enabled IN (0,1));
ALTER TABLE wiki_moderation_settings ADD COLUMN maintenance_message TEXT NOT NULL
    DEFAULT 'Il wiki è temporaneamente indisponibile per interventi di manutenzione.'
    CHECK (typeof(maintenance_message) = 'text'
        AND length(trim(maintenance_message)) BETWEEN 1 AND 2000
        AND length(maintenance_message) <= 2000 AND instr(maintenance_message,char(0)) = 0);
ALTER TABLE wiki_moderation_settings ADD COLUMN maintenance_version INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(maintenance_version) = 'integer' AND maintenance_version >= 0);

-- All existing consumers (including the guarded writes in the attachment
-- services and account creation) will see the effective maintenance policy.
DROP VIEW user_moderation_policy;
DROP VIEW site_moderation_policy;
CREATE VIEW site_moderation_policy AS
SELECT emergency_level, public_registration_enabled,
       (maintenance_enabled = 0 AND emergency_level = 0 AND public_registration_enabled = 1) AS registration_allowed,
       maintenance_enabled
FROM wiki_moderation_settings WHERE id = 1;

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
    (a.effective_state = 'active' AND (s.maintenance_enabled = 0 OR a.role = 'admin')) AS can_login,
    CASE
        WHEN a.effective_state <> 'active' THEN 0
        WHEN a.role = 'admin' THEN 1
        WHEN s.maintenance_enabled = 1 THEN 0
        WHEN s.emergency_level = 0 THEN 1
        WHEN s.emergency_level IN (1, 2) AND a.role = 'staff' THEN 1
        WHEN s.emergency_level = 1 AND a.is_trusted = 1 THEN 1
        ELSE 0
    END AS can_contribute
FROM accounts a CROSS JOIN site_moderation_policy s;

-- Release excluded leases atomically with activation, including rollback
-- on failure. Sessions are not deleted; they become usable again on reopening.
CREATE TRIGGER maintenance_release_edit_locks
AFTER UPDATE OF maintenance_enabled ON wiki_moderation_settings
WHEN OLD.maintenance_enabled = 0 AND NEW.maintenance_enabled = 1
BEGIN
    DELETE FROM page_edit_locks
    WHERE NOT EXISTS (SELECT 1 FROM user_moderation_policy p
                      WHERE p.user_id = page_edit_locks.user_id AND p.can_contribute = 1);
END;
