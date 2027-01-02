//! Temporary, database-backed editing leases for existing pages.

use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

pub const LOCK_DURATION_SECONDS: u64 = 300;

/// The raw token identifies one editor instance, not just one user.
pub struct EditLease {
    pub token: String,
    pub base_revision: i64,
    pub expires_at: String,
}

/// Public metadata only: never expose the token or its hash.
#[derive(sqlx::FromRow)]
pub struct ActiveEditLock {
    pub nickname: String,
    pub expires_at: String,
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn expiration_modifier() -> String {
    format!("+{LOCK_DURATION_SECONDS} seconds")
}

// The INSERT and replacement of an expired lease are one SQLite statement.
// A stale editor cannot acquire a fresh lease after a content or lifecycle revision.
// Attachment-only revisions do not make an otherwise valid lease stale.
const ACQUIRE_SQL: &str = "
    INSERT INTO page_edit_locks
        (page_id, user_id, lock_token_hash, base_revision, expires_at)
    SELECT p.id, u.id, ?, ?, datetime('now', ?)
    FROM pages p
    JOIN users u ON u.id = ?
    WHERE p.id = ?
      AND (p.effective_write_restricted = 0 OR u.role IN ('staff', 'admin'))
      AND EXISTS (
          SELECT 1 FROM page_revisions WHERE page_id = p.id AND revision_number = ?
      )
      AND NOT EXISTS (
          SELECT 1 FROM page_revisions
          WHERE page_id = p.id AND revision_number > ? AND revision_kind <> 'attachment'
      )
    ON CONFLICT(page_id) DO UPDATE SET
        user_id = excluded.user_id,
        lock_token_hash = excluded.lock_token_hash,
        base_revision = excluded.base_revision,
        acquired_at = CURRENT_TIMESTAMP,
        expires_at = excluded.expires_at
    WHERE page_edit_locks.expires_at <= CURRENT_TIMESTAMP
    RETURNING expires_at
";

/// Attempts to obtain a new lease, even for a second tab of the same user.
/// None means the page/revision/permission is unsuitable or another lease is active.
pub async fn acquire(
    connection: &mut SqliteConnection,
    page_id: i64,
    user_id: i64,
    base_revision: i64,
) -> Result<Option<EditLease>, sqlx::Error> {
    let token = new_token();
    let expires_at = sqlx::query_scalar::<_, String>(ACQUIRE_SQL)
        .bind(token_hash(&token))
        .bind(base_revision)
        .bind(expiration_modifier())
        .bind(user_id)
        .bind(page_id)
        .bind(base_revision)
        .bind(base_revision)
        .fetch_optional(connection)
        .await?;

    Ok(expires_at.map(|expires_at| EditLease {
        token,
        base_revision,
        expires_at,
    }))
}

const RENEW_SQL: &str = "
    UPDATE page_edit_locks
    SET expires_at = datetime('now', ?)
    WHERE page_id = ? AND user_id = ? AND lock_token_hash = ?
      AND expires_at > CURRENT_TIMESTAMP
      AND EXISTS (
          SELECT 1 FROM page_revisions
          WHERE page_id = page_edit_locks.page_id
            AND revision_number = page_edit_locks.base_revision
      )
      AND NOT EXISTS (
          SELECT 1 FROM page_revisions
          WHERE page_id = page_edit_locks.page_id
            AND revision_number > page_edit_locks.base_revision
            AND revision_kind <> 'attachment'
      )
      AND EXISTS (
          SELECT 1 FROM pages p JOIN users u ON u.id = page_edit_locks.user_id
          WHERE p.id = page_edit_locks.page_id
            AND (p.effective_write_restricted = 0 OR u.role IN ('staff', 'admin'))
      )
    RETURNING expires_at
";

/// Extends only the caller's still-valid lease; an expired lease cannot be revived.
pub async fn renew(
    connection: &mut SqliteConnection,
    page_id: i64,
    user_id: i64,
    token: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(RENEW_SQL)
        .bind(expiration_modifier())
        .bind(page_id)
        .bind(user_id)
        .bind(token_hash(token))
        .fetch_optional(connection)
        .await
}

const RELEASE_SQL: &str = "
    DELETE FROM page_edit_locks
    WHERE page_id = ? AND user_id = ? AND lock_token_hash = ?
";

/// Releases only the exact lease. A delayed request cannot remove its successor.
pub async fn release(
    connection: &mut SqliteConnection,
    page_id: i64,
    user_id: i64,
    token: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(RELEASE_SQL)
        .bind(page_id)
        .bind(user_id)
        .bind(token_hash(token))
        .execute(connection)
        .await?;

    Ok(result.rows_affected() == 1)
}

const ACTIVE_LOCK_SQL: &str = "
    SELECT u.nickname, l.expires_at
    FROM page_edit_locks l
    JOIN users u ON u.id = l.user_id
    WHERE l.page_id = ? AND l.expires_at > CURRENT_TIMESTAMP
";

/// Returns display information for an unexpired lease.
/// This read is informational, not an atomic authorization to save.
pub async fn active_lock(
    connection: &mut SqliteConnection,
    page_id: i64,
) -> Result<Option<ActiveEditLock>, sqlx::Error> {
    sqlx::query_as::<_, ActiveEditLock>(ACTIVE_LOCK_SQL)
        .bind(page_id)
        .fetch_optional(connection)
        .await
}

// Consume the lease as the first write in the save transaction.
// If saving fails, rollback restores the lease. No competing writer can
// acquire it until the page update and its revision have been committed.
const CONSUME_SQL: &str = "
    DELETE FROM page_edit_locks
    WHERE page_id = ? AND user_id = ? AND lock_token_hash = ?
      AND base_revision = ? AND expires_at > CURRENT_TIMESTAMP
      AND EXISTS (
          SELECT 1 FROM page_revisions
          WHERE page_id = page_edit_locks.page_id
            AND revision_number = page_edit_locks.base_revision
      )
      AND NOT EXISTS (
          SELECT 1 FROM page_revisions
          WHERE page_id = page_edit_locks.page_id
            AND revision_number > page_edit_locks.base_revision
            AND revision_kind <> 'attachment'
      )
      AND EXISTS (
          SELECT 1 FROM pages p JOIN users u ON u.id = page_edit_locks.user_id
          WHERE p.id = page_edit_locks.page_id AND p.path = ?
            AND (p.effective_write_restricted = 0 OR u.role IN ('staff', 'admin'))
      )
    RETURNING page_id
";

/// Requires the same transaction as the page update and revision insertion.
pub async fn consume_for_save(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    page_id: i64,
    user_id: i64,
    token: &str,
    base_revision: i64,
    path: &str,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(CONSUME_SQL)
        .bind(page_id)
        .bind(user_id)
        .bind(token_hash(token))
        .bind(base_revision)
        .bind(path)
        .fetch_optional(&mut **tx)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};

    async fn database() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        sqlx::migrate!().run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, nickname, email, role) VALUES
             (1, 'ciao', 'ciao@example.com', 'user'),
             (2, 'bau', 'bau@example.com', 'admin')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO pages (id, path, title, markdown) VALUES (1, 'Prova', 'Prova', 'A')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO page_revisions (page_id, revision_number, title, markdown)
             VALUES (1, 1, 'Prova', 'A')",
        )
        .execute(&pool)
        .await
        .unwrap();

        pool
    }

    #[tokio::test]
    async fn only_one_editor_can_hold_a_page() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();

        let lease = acquire(&mut conn, 1, 1, 1).await.unwrap().unwrap();
        assert_eq!(lease.base_revision, 1);
        assert_eq!(lease.token.len(), 64);
        assert!(acquire(&mut conn, 1, 2, 1).await.unwrap().is_none());
        assert!(acquire(&mut conn, 1, 1, 1).await.unwrap().is_none());
        let lock = active_lock(&mut conn, 1).await.unwrap().unwrap();
        assert_eq!(lock.nickname, "ciao");
        assert_eq!(lock.expires_at, lease.expires_at);

        let stored: String = sqlx::query_scalar("SELECT lock_token_hash FROM page_edit_locks")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(stored, token_hash(&lease.token));
        assert_ne!(stored, lease.token);

        assert!(renew(&mut conn, 1, 2, &lease.token).await.unwrap().is_none());
        assert!(renew(&mut conn, 1, 1, "wrong").await.unwrap().is_none());
        assert!(renew(&mut conn, 1, 1, &lease.token).await.unwrap().is_some());
        assert!(!release(&mut conn, 1, 2, &lease.token).await.unwrap());
        assert!(release(&mut conn, 1, 1, &lease.token).await.unwrap());
        assert!(active_lock(&mut conn, 1).await.unwrap().is_none());
        assert!(acquire(&mut conn, 1, 2, 1).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn renewal_extends_a_live_lease_without_changing_its_token() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();
        let lease = acquire(&mut conn, 1, 1, 1).await.unwrap().unwrap();
        let shortened: String = sqlx::query_scalar(
            "UPDATE page_edit_locks SET expires_at = datetime('now', '+30 seconds')
             WHERE page_id = 1 RETURNING expires_at",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();

        let extended = renew(&mut conn, 1, 1, &lease.token).await.unwrap().unwrap();
        assert!(extended > shortened);
        let lock = active_lock(&mut conn, 1).await.unwrap().unwrap();
        assert_eq!(lock.expires_at, extended);
        assert!(acquire(&mut conn, 1, 2, 1).await.unwrap().is_none());
        assert!(release(&mut conn, 1, 1, &lease.token).await.unwrap());
    }

    #[tokio::test]
    async fn expired_lease_cannot_remove_its_successor() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();
        let old = acquire(&mut conn, 1, 1, 1).await.unwrap().unwrap();

        // Simulate expiry without waiting five minutes.
        sqlx::query("UPDATE page_edit_locks SET expires_at = datetime('now', '-1 second')")
            .execute(&mut *conn)
            .await
            .unwrap();

        assert!(active_lock(&mut conn, 1).await.unwrap().is_none());
        assert!(renew(&mut conn, 1, 1, &old.token).await.unwrap().is_none());
        let new = acquire(&mut conn, 1, 1, 1).await.unwrap().unwrap();
        assert_ne!(old.token, new.token);
        assert!(!release(&mut conn, 1, 1, &old.token).await.unwrap());
        assert!(renew(&mut conn, 1, 1, &new.token).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn save_consumes_only_the_valid_lease_and_rollback_preserves_it() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();
        let lease = acquire(&mut conn, 1, 1, 1).await.unwrap().unwrap();
        drop(conn);

        let mut tx = pool.begin().await.unwrap();
        assert!(consume_for_save(&mut tx, 1, 2, &lease.token, 1, "Prova").await.unwrap().is_none());
        assert!(consume_for_save(&mut tx, 1, 1, &lease.token, 2, "Prova").await.unwrap().is_none());
        assert!(consume_for_save(&mut tx, 1, 1, &lease.token, 1, "Altra").await.unwrap().is_none());
        assert!(consume_for_save(&mut tx, 1, 1, "wrong", 1, "Prova").await.unwrap().is_none());
        assert_eq!(consume_for_save(&mut tx, 1, 1, &lease.token, 1, "Prova").await.unwrap(), Some(1));
        tx.rollback().await.unwrap();

        let mut conn = pool.acquire().await.unwrap();
        assert!(active_lock(&mut conn, 1).await.unwrap().is_some());
        drop(conn);

        let mut tx = pool.begin().await.unwrap();
        assert_eq!(consume_for_save(&mut tx, 1, 1, &lease.token, 1, "Prova").await.unwrap(), Some(1));
        tx.commit().await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        assert!(active_lock(&mut conn, 1).await.unwrap().is_none());
        assert!(acquire(&mut conn, 1, 2, 1).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn revision_and_permissions_are_checked() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();
        assert!(acquire(&mut conn, 1, 1, 2).await.unwrap().is_none());
        assert!(acquire(&mut conn, 99, 1, 1).await.unwrap().is_none());
        assert!(acquire(&mut conn, 1, 99, 1).await.unwrap().is_none());

        let lease = acquire(&mut conn, 1, 1, 1).await.unwrap().unwrap();
        sqlx::query("UPDATE pages SET is_protected = 1 WHERE id = 1")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(renew(&mut conn, 1, 1, &lease.token).await.unwrap().is_none());
        assert!(release(&mut conn, 1, 1, &lease.token).await.unwrap());
        assert!(acquire(&mut conn, 1, 1, 1).await.unwrap().is_none());

        let admin = acquire(&mut conn, 1, 2, 1).await.unwrap().unwrap();
        sqlx::query(
            "INSERT INTO page_revisions (page_id, revision_number, title, markdown)
             VALUES (1, 2, 'Prova', 'B')",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        assert!(renew(&mut conn, 1, 2, &admin.token).await.unwrap().is_none());
        assert!(release(&mut conn, 1, 2, &admin.token).await.unwrap());
        assert!(acquire(&mut conn, 1, 2, 1).await.unwrap().is_none());
        assert!(acquire(&mut conn, 1, 2, 2).await.unwrap().is_some());
    }
}
