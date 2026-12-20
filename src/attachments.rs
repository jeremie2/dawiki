//! Database model for stable media URLs and current-page references.
//! File storage, authorization, HTTP and renderer integration come in later steps.

use sqlx::{Sqlite, SqliteConnection, Transaction};

#[derive(Debug, PartialEq, Eq, sqlx::FromRow, serde::Serialize)]
pub struct Attachment {
    pub id: i64,
    pub owner_page_id: Option<i64>,
    pub detached_from_path: Option<String>,
    pub detached_at: Option<String>,
    pub file_name: String,
    pub created_at: String,
    pub active_storage_key: Option<String>,
    pub active_media_type: Option<String>,
    pub active_size_bytes: Option<i64>,
    pub active_uploaded_at: Option<String>,
    pub active_uploaded_by: Option<i64>,
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow, serde::Serialize)]
pub struct TrashedAttachment {
    pub id: i64,
    pub attachment_id: i64,
    pub storage_key: String,
    pub media_type: String,
    pub size_bytes: i64,
    pub uploaded_at: String,
    pub uploaded_by: Option<i64>,
    pub trashed_at: String,
    pub trashed_by: Option<i64>,
    pub purge_pending: i64,
}

/// Decoded, canonical target of a local media URL, not a physical path.
#[derive(Debug, PartialEq, Eq)]
pub struct MediaReference {
    pub attachment_id: i64,
    pub file_name: String,
}

/// Resolve the stable identity by BOTH URL components, even if inactive.
/// Serving a file later additionally requires an active_storage_key.
pub async fn find(
    connection: &mut SqliteConnection,
    id: i64,
    file_name: &str,
) -> Result<Option<Attachment>, sqlx::Error> {
    sqlx::query_as::<_, Attachment>(
        "SELECT * FROM attachments WHERE id = ? AND file_name = ?",
    )
    .bind(id)
    .bind(file_name)
    .fetch_optional(connection)
    .await
}

/// Includes inactive identities so a same-name upload can reuse the ID.
pub async fn list_owned(
    connection: &mut SqliteConnection,
    owner_page_id: i64,
) -> Result<Vec<Attachment>, sqlx::Error> {
    sqlx::query_as::<_, Attachment>(
        "SELECT * FROM attachments WHERE owner_page_id = ? ORDER BY file_name",
    )
    .bind(owner_page_id)
    .fetch_all(connection)
    .await
}

pub async fn list_trash(
    connection: &mut SqliteConnection,
    owner_page_id: i64,
) -> Result<Vec<TrashedAttachment>, sqlx::Error> {
    sqlx::query_as::<_, TrashedAttachment>(
        "SELECT t.* FROM attachment_trash t
         JOIN attachments a ON a.id = t.attachment_id
         WHERE a.owner_page_id = ? ORDER BY t.id DESC",
    )
    .bind(owner_page_id)
    .fetch_all(connection)
    .await
}

/// Only identities detached from a deleted page belong to the archive.
pub async fn list_detached(
    connection: &mut SqliteConnection,
) -> Result<Vec<Attachment>, sqlx::Error> {
    sqlx::query_as::<_, Attachment>(
        "SELECT * FROM attachments WHERE owner_page_id IS NULL ORDER BY file_name,id",
    ).fetch_all(connection).await
}

pub async fn list_detached_trash(
    connection: &mut SqliteConnection,
) -> Result<Vec<TrashedAttachment>, sqlx::Error> {
    sqlx::query_as::<_, TrashedAttachment>(
        "SELECT t.* FROM attachment_trash t JOIN attachments a ON a.id=t.attachment_id
         WHERE a.owner_page_id IS NULL ORDER BY t.id DESC",
    ).fetch_all(connection).await
}

#[derive(sqlx::FromRow)]
pub struct ReferencedAttachment {
    pub attachment_id: i64,
    pub file_name: String,
    pub matched_id: Option<i64>,
    pub owner_page_id: Option<i64>,
    pub owner_path: Option<String>,
    pub detached_from_path: Option<String>,
    pub active: bool,
}

/// Resolve references against BOTH URL components in the verified current
/// source bundle. An unknown ID or wrong name never attaches to another file.
pub async fn referenced_attachments(
    connection: &mut SqliteConnection,
    page_id: i64,
    render_version: i64,
) -> Result<Vec<ReferencedAttachment>, sqlx::Error> {
    sqlx::query_as::<_, ReferencedAttachment>(
        "SELECT r.attachment_id,r.file_name,a.id AS matched_id,a.owner_page_id,
                owner.path AS owner_path,a.detached_from_path,a.active_storage_key IS NOT NULL AS active
         FROM attachment_references r
         JOIN pages current ON current.id=r.page_id
         LEFT JOIN attachments a ON a.id=r.attachment_id AND a.file_name=r.file_name
         LEFT JOIN pages owner ON owner.id=a.owner_page_id
         WHERE r.page_id=? AND current.render_version=? AND current.html IS NOT NULL AND current.toc_html IS NOT NULL
         ORDER BY r.file_name,r.attachment_id",
    ).bind(page_id).bind(render_version).fetch_all(connection).await
}

/// Includes even inactive detached identities (their references are broken).
pub async fn verified_detached_usage(
    connection: &mut SqliteConnection,
    render_version: i64,
) -> Result<Vec<(i64, i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id,p.id,p.path FROM attachments a
         JOIN attachment_references r ON r.attachment_id=a.id AND r.file_name=a.file_name
         JOIN pages p ON p.id=r.page_id
         WHERE a.owner_page_id IS NULL AND p.render_version=? AND p.html IS NOT NULL AND p.toc_html IS NOT NULL
         ORDER BY a.id,p.path",
    ).bind(render_version).fetch_all(connection).await
}

/// Includes the owner if its current page actually references the image.
/// Page paths are read from pages, so renaming a page needs no reference rewrite.
pub async fn pages_using(
    connection: &mut SqliteConnection,
    id: i64,
    file_name: &str,
) -> Result<Vec<(i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT p.id, p.path FROM attachment_references r
         JOIN pages p ON p.id = r.page_id
         WHERE r.attachment_id = ? AND r.file_name = ? ORDER BY p.path",
    )
    .bind(id)
    .bind(file_name)
    .fetch_all(connection)
    .await
}

/// Whether every current page has the complete derived bundle for this
/// renderer/index version. Do not equate an incomplete index with no usage.
pub async fn reference_index_complete(
    connection: &mut SqliteConnection,
    render_version: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (
            SELECT 1 FROM pages
            WHERE render_version IS NOT ? OR html IS NULL OR toc_html IS NULL
         )",
    )
    .bind(render_version)
    .fetch_one(connection)
    .await
}

/// All VERIFIED referring pages for the owner's active files, in one query.
/// The completeness check and this query must share the same read snapshot.
pub async fn verified_owned_usage(
    connection: &mut SqliteConnection,
    owner_page_id: i64,
    render_version: i64,
) -> Result<Vec<(i64, i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id, p.id, p.path
         FROM attachments a
         JOIN attachment_references r ON r.attachment_id = a.id AND r.file_name = a.file_name
         JOIN pages p ON p.id = r.page_id
         WHERE a.owner_page_id = ? AND a.active_storage_key IS NOT NULL
           AND p.render_version = ? AND p.html IS NOT NULL AND p.toc_html IS NOT NULL
         ORDER BY a.id, p.path",
    )
    .bind(owner_page_id)
    .bind(render_version)
    .fetch_all(connection)
    .await
}

/// Returns all current references with whether a metadata record is active.
/// An unknown target, an inaccurate filename and an inactive identity are
/// missing. Physical file existence will be checked by the serving layer.
pub async fn reference_statuses(
    connection: &mut SqliteConnection,
    page_id: i64,
) -> Result<Vec<(i64, String, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.attachment_id, r.file_name, a.active_storage_key IS NOT NULL
         FROM attachment_references r LEFT JOIN attachments a
         ON a.id = r.attachment_id AND a.file_name = r.file_name
         WHERE r.page_id = ? ORDER BY r.attachment_id, r.file_name",
    )
    .bind(page_id)
    .fetch_all(connection)
    .await
}

/// Replace the derived reference set, deduplicating repeated uses.
/// The caller will supply targets extracted from sanitized HTML and must commit
/// this in the SAME transaction as the current snapshot (or roll back on error).
/// This operation deliberately neither modifies pages nor creates revisions.
pub async fn replace_references(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    references: &[MediaReference],
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM attachment_references WHERE page_id = ?")
        .bind(page_id)
        .execute(&mut **tx)
        .await?;
    for reference in references {
        sqlx::query(
            "INSERT INTO attachment_references (page_id, attachment_id, file_name)
             VALUES (?, ?, ?)
             ON CONFLICT (page_id, attachment_id, file_name) DO NOTHING",
        )
        .bind(page_id)
        .bind(reference.attachment_id)
        .bind(&reference.file_name)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    #[tokio::test]
    async fn queries_and_reference_replacement_use_stable_identity() {
        let db = SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO pages(id,path,title,markdown) VALUES
             (1,'Owner','Owner',''), (2,'Guide','Guide','')",
        ).execute(&db).await.unwrap();
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO attachments(owner_page_id,file_name,active_storage_key,
              active_media_type,active_size_bytes,active_uploaded_at)
             VALUES (1,'image.png',?,'image/png',100,CURRENT_TIMESTAMP) RETURNING id",
        ).bind("a".repeat(64)).fetch_one(&db).await.unwrap();
        let mut tx = db.begin().await.unwrap();
        replace_references(&mut tx, 2, &[
            MediaReference { attachment_id: id, file_name: "image.png".into() },
            MediaReference { attachment_id: id, file_name: "image.png".into() },
            MediaReference { attachment_id: id, file_name: "wrong.png".into() },
            MediaReference { attachment_id: id + 99, file_name: "missing.png".into() },
        ]).await.unwrap();
        tx.commit().await.unwrap();

        let mut conn = db.acquire().await.unwrap();
        assert_eq!(list_owned(&mut conn, 1).await.unwrap().len(), 1);
        assert!(list_trash(&mut conn, 1).await.unwrap().is_empty());
        assert!(find(&mut conn, id, "image.png").await.unwrap().is_some());
        assert!(find(&mut conn, id, "wrong.png").await.unwrap().is_none());
        assert_eq!(pages_using(&mut conn, id, "image.png").await.unwrap(),
                   vec![(2, "Guide".to_string())]);
        assert_eq!(reference_statuses(&mut conn, 2).await.unwrap(), vec![
            (id, "image.png".to_string(), true),
            (id, "wrong.png".to_string(), false),
            (id + 99, "missing.png".to_string(), false),
        ]);
        drop(conn);

        let mut tx = db.begin().await.unwrap();
        replace_references(&mut tx, 2, &[]).await.unwrap();
        tx.rollback().await.unwrap();
        let mut conn = db.acquire().await.unwrap();
        assert_eq!(reference_statuses(&mut conn, 2).await.unwrap().len(), 3);
        drop(conn);
        let mut tx = db.begin().await.unwrap();
        replace_references(&mut tx, 2, &[]).await.unwrap();
        tx.commit().await.unwrap();
        let mut conn = db.acquire().await.unwrap();
        assert!(reference_statuses(&mut conn, 2).await.unwrap().is_empty());
    }
}
