//! Read the current moderation policy from SQLite, independently of the login
//! provider. The same policy is checked in authenticated write transactions.
//! Page ACLs, CSRF, the required role and edit leases remain separate checks.

use sqlx::SqliteConnection;

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct SitePolicy {
    pub emergency_level: i64,
    pub public_registration_enabled: bool,
    pub registration_allowed: bool,
}

/// Site-wide settings including the editable plain-text notice.
#[derive(Debug, PartialEq, Eq, sqlx::FromRow, serde::Serialize)]
pub struct SiteSettings {
    pub emergency_level: i64,
    pub public_registration_enabled: bool,
    pub registration_allowed: bool,
    pub version: i64,
    pub public_notice: String,
    pub maintenance_enabled: bool,
}

const SITE_SETTINGS_SQL: &str = "
    SELECT p.emergency_level,p.public_registration_enabled,p.registration_allowed,s.version,s.public_notice,p.maintenance_enabled
    FROM site_moderation_policy p CROSS JOIN wiki_moderation_settings s WHERE s.id=1";

pub async fn site_settings(connection: &mut SqliteConnection) -> Result<SiteSettings, sqlx::Error> {
    sqlx::query_as::<_, SiteSettings>(SITE_SETTINGS_SQL).fetch_one(connection).await
}

impl SiteSettings {
    pub fn insert_public_context(&self, context: &mut tera::Context) {
        context.insert("site_emergency_level", &self.emergency_level);
        context.insert("site_registration_allowed", &self.registration_allowed);
        context.insert("site_public_notice", &self.public_notice);
        context.insert("site_maintenance_enabled", &self.maintenance_enabled);
    }
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow, serde::Serialize)]
pub struct AccountPolicy {
    pub user_id: i64,
    pub role: String,
    pub is_trusted: bool,
    pub moderation_state: String,
    pub suspended_until: Option<String>,
    pub effective_state: String,
    pub can_login: bool,
    pub can_contribute: bool,
}

const SITE_POLICY_SQL: &str = "
    SELECT emergency_level, public_registration_enabled, registration_allowed
    FROM site_moderation_policy";

const ACCOUNT_POLICY_SQL: &str = "
    SELECT user_id, role, is_trusted, moderation_state, suspended_until,
           effective_state, can_login, can_contribute
    FROM user_moderation_policy WHERE user_id = ?";

const LIVE_SESSION_POLICY_SQL: &str = "
    SELECT p.user_id, p.role, p.is_trusted, p.moderation_state, p.suspended_until,
           p.effective_state, p.can_login, p.can_contribute
    FROM user_moderation_policy p JOIN user_sessions s ON s.user_id = p.user_id
    WHERE p.user_id = ? AND s.token_hash = ? AND s.expires_at > CURRENT_TIMESTAMP
      AND p.can_login = 1";

/// Missing settings are an error, never an implicit open wiki.
pub async fn site_policy(connection: &mut SqliteConnection) -> Result<SitePolicy, sqlx::Error> {
    sqlx::query_as::<_, SitePolicy>(SITE_POLICY_SQL)
        .fetch_one(connection).await
}

/// Account policy, including individually blocked or suspended accounts.
/// An account ID alone is NOT evidence of authentication.
pub async fn account_policy(
    connection: &mut SqliteConnection, user_id: i64,
) -> Result<Option<AccountPolicy>, sqlx::Error> {
    sqlx::query_as::<_, AccountPolicy>(ACCOUNT_POLICY_SQL)
        .bind(user_id).fetch_optional(connection).await
}

/// Re-read the exact session and the current policy on the supplied connection.
/// Pass the hash of the presented session token, not a hash supplied by a form.
/// A blocked or suspended user, expired/revoked session or missing settings
/// yields no identity. A valid user may still have can_contribute=false.
/// For mutations call this under the same SQLite write guard as the operation.
pub async fn live_session_policy(
    connection: &mut SqliteConnection, user_id: i64, token_hash: &str,
) -> Result<Option<AccountPolicy>, sqlx::Error> {
    sqlx::query_as::<_, AccountPolicy>(LIVE_SESSION_POLICY_SQL)
        .bind(user_id).bind(token_hash).fetch_optional(connection).await
}

/// The exact presented session, not merely an actor ID. Constructed from
/// the authenticated request; never accept the hash from form parameters.
#[derive(Clone)]
pub(crate) struct SessionActor {
    pub user_id: i64,
    token_hash: String,
}

impl SessionActor {
    pub(crate) fn new(user_id: i64, token_hash: String) -> Self {
        Self { user_id, token_hash }
    }

    /// A valid session may release its own lease even in read-only mode.
    pub(crate) async fn is_live(&self, connection: &mut SqliteConnection) -> Result<bool, sqlx::Error> {
        Ok(live_session_policy(connection, self.user_id, &self.token_hash).await?.is_some())
    }

    /// Call under the same write guard as the operation.
    pub(crate) async fn can_contribute(&self, connection: &mut SqliteConnection) -> Result<bool, sqlx::Error> {
        Ok(live_session_policy(connection, self.user_id, &self.token_hash)
            .await?.is_some_and(|policy| policy.can_contribute))
    }
}

#[cfg(test)]
pub(crate) fn test_actor(user_id: i64) -> SessionActor {
    SessionActor::new(user_id, format!("test-session-{user_id}"))
}

#[cfg(test)]
pub(crate) async fn seed_test_sessions(db: &sqlx::SqlitePool) {
    for id in sqlx::query_scalar::<_, i64>("SELECT id FROM users").fetch_all(db).await.unwrap() {
        sqlx::query("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(?,?,datetime('now','+1 day'))")
            .bind(id).bind(format!("test-session-{id}")).execute(db).await.unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};

    async fn database() -> SqlitePool {
        let pool = SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id,nickname,email,role,is_trusted) VALUES
            (1,'ordinary','ordinary@example.invalid','user',0),
            (2,'trusted','trusted@example.invalid','user',1),
            (3,'staff','staff@example.invalid','staff',0),
            (4,'admin','admin@example.invalid','admin',0)"
        ).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES
            (1,'session-ordinary',datetime('now','+1 day')),
            (2,'session-trusted',datetime('now','+1 day')),
            (3,'session-staff',datetime('now','+1 day')),
            (4,'session-admin',datetime('now','+1 day'))"
        ).execute(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn policy_matrix_and_registration_preference() {
        let pool = database().await;
        let mut connection = pool.acquire().await.unwrap();
        let initial = site_policy(&mut connection).await.unwrap();
        assert_eq!(initial, SitePolicy {
            emergency_level: 0, public_registration_enabled: true, registration_allowed: true,
        });

        let expected = [
            [true, true, true, true],
            [false, true, true, true],
            [false, false, true, true],
            [false, false, false, true],
        ];
        for (level, outcomes) in expected.into_iter().enumerate() {
            for enabled in [true, false] {
                sqlx::query("UPDATE wiki_moderation_settings SET emergency_level=?,public_registration_enabled=? WHERE id=1")
                    .bind(level as i64).bind(enabled).execute(&mut *connection).await.unwrap();
                assert_eq!(site_policy(&mut connection).await.unwrap(), SitePolicy {
                    emergency_level: level as i64, public_registration_enabled: enabled,
                    registration_allowed: enabled && level == 0,
                });
                for (index, allowed) in outcomes.into_iter().enumerate() {
                    let policy = account_policy(&mut connection, index as i64 + 1).await.unwrap().unwrap();
                    assert!(policy.can_login);
                    assert_eq!(policy.can_contribute, allowed);
                }
            }
        }
        assert!(account_policy(&mut connection, 999).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn account_state_and_exact_live_session_are_re_read() {
        let pool = database().await;
        let mut connection = pool.acquire().await.unwrap();
        let initial = live_session_policy(&mut connection, 1, "session-ordinary").await.unwrap().unwrap();
        assert_eq!(initial.user_id, 1);
        assert_eq!(initial.role, "user");
        assert!(initial.can_contribute);
        assert!(live_session_policy(&mut connection, 1, "session-trusted").await.unwrap().is_none());
        assert!(live_session_policy(&mut connection, 1, "unknown").await.unwrap().is_none());

        // Emergency restricts contribution, not authentication.
        sqlx::query("UPDATE wiki_moderation_settings SET emergency_level=1")
            .execute(&mut *connection).await.unwrap();
        let restricted = live_session_policy(&mut connection, 1, "session-ordinary").await.unwrap().unwrap();
        assert!(restricted.can_login && !restricted.can_contribute);
        sqlx::query("UPDATE users SET is_trusted=1 WHERE id=1")
            .execute(&mut *connection).await.unwrap();
        assert!(live_session_policy(&mut connection, 1, "session-ordinary").await.unwrap().unwrap().can_contribute);

        sqlx::query("UPDATE users SET moderation_state='suspended',suspended_until=datetime('now','+1 day') WHERE id=1")
            .execute(&mut *connection).await.unwrap();
        let policy = account_policy(&mut connection, 1).await.unwrap().unwrap();
        assert_eq!(policy.effective_state, "suspended");
        assert!(!policy.can_login && !policy.can_contribute);
        assert!(live_session_policy(&mut connection, 1, "session-ordinary").await.unwrap().is_none());

        // Simulate the passing of time without needing to wait or a background job.
        sqlx::query("UPDATE users SET suspended_until=datetime('now','-1 second') WHERE id=1")
            .execute(&mut *connection).await.unwrap();
        let policy = account_policy(&mut connection, 1).await.unwrap().unwrap();
        assert_eq!(policy.moderation_state, "suspended");
        assert_eq!(policy.effective_state, "active");
        assert!(policy.can_login && policy.can_contribute);

        sqlx::query("UPDATE users SET moderation_state='blocked',suspended_until=NULL WHERE id=1")
            .execute(&mut *connection).await.unwrap();
        assert!(live_session_policy(&mut connection, 1, "session-ordinary").await.unwrap().is_none());
        sqlx::query("UPDATE users SET moderation_state='active' WHERE id=1")
            .execute(&mut *connection).await.unwrap();
        // Step 2 will revoke sessions on sanction; exercise revocation itself here.
        sqlx::query("DELETE FROM user_sessions WHERE user_id=1")
            .execute(&mut *connection).await.unwrap();
        assert!(live_session_policy(&mut connection, 1, "session-ordinary").await.unwrap().is_none());
        sqlx::query("UPDATE user_sessions SET expires_at=CURRENT_TIMESTAMP WHERE user_id=2")
            .execute(&mut *connection).await.unwrap();
        assert!(live_session_policy(&mut connection, 2, "session-trusted").await.unwrap().is_none());

        sqlx::query("DELETE FROM wiki_moderation_settings").execute(&mut *connection).await.unwrap();
        assert!(site_policy(&mut connection).await.is_err());
        assert!(account_policy(&mut connection, 4).await.unwrap().is_none());
        assert!(live_session_policy(&mut connection, 4, "session-admin").await.unwrap().is_none());
    }
}
