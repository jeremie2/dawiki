//! Shared transactional write operations for page snapshots.
//! The caller must acquire the write guard before invoking these functions.

use crate::{error::AppError, page_categories, page_metadata::{self, PageMetadata}};
use crate::render_cache::{PreparedRender, RENDER_VERSION};
use sqlx::{Sqlite, SqliteConnection, Transaction};

const RECENT_COMMENTS_SQL: &str = "
    SELECT r.comment FROM page_revisions r
    JOIN pages p ON p.id=r.page_id JOIN users u ON u.id=r.author_id
    WHERE r.author_id=? AND r.revision_kind='content'
      AND r.comment IS NOT NULL AND trim(r.comment)<>''
      AND (p.is_hidden=0 OR u.role IN ('staff','admin'))
    GROUP BY r.comment
    ORDER BY MAX(r.id) DESC
    LIMIT 20";

/// Recent distinct comments from this author, newest revision first.
/// The caller has resolved the exact session in the same read snapshot.
pub async fn recent_comments(
    connection: &mut SqliteConnection,
    author_id: i64,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(RECENT_COMMENTS_SQL)
        .bind(author_id)
        .fetch_all(connection)
        .await
}

/// Append title, Markdown, forum topic, releases and categories atomically.
pub async fn append_revision(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    author_id: i64,
    comment: Option<&str>,
) -> Result<(), sqlx::Error> {
    append_revision_kind(tx, page_id, author_id, comment, "content").await
}

/// Record an attachment event in the same transaction as its publication.
/// Keep the canonical source, current metadata and rendered cache unchanged.
pub async fn record_attachment_change(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    author_id: i64,
    comment: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE pages SET updated_at = CURRENT_TIMESTAMP WHERE id = ?")
        .bind(page_id)
        .execute(&mut **tx)
        .await?;
    append_revision_kind(tx, page_id, author_id, Some(comment), "attachment").await
}

/// Record a lifecycle event after its state transition, in the same transaction.
pub async fn record_page_lifecycle_change(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    author_id: i64,
    trashed: bool,
    comment: Option<&str>,
) -> Result<(), sqlx::Error> {
    let kind = if trashed { "trash" } else { "restore" };
    append_revision_kind(tx, page_id, author_id, comment, kind).await
}

/// Record a rename snapshot after changing the path and automatic title.
pub async fn record_page_rename(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    author_id: i64,
    old_path: &str,
    new_path: &str,
) -> Result<(), sqlx::Error> {
    let comment = format!("/{old_path} → /{new_path}");
    append_revision_kind(tx, page_id, author_id, Some(&comment), "rename").await
}

async fn append_revision_kind(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    author_id: i64,
    comment: Option<&str>,
    kind: &str,
) -> Result<(), sqlx::Error> {
    let revision_id = sqlx::query_scalar::<_, i64>(
        "INSERT INTO page_revisions
             (page_id, revision_number, title, markdown, author_id, created_at, comment, forum_topic_id, revision_kind)
         SELECT id, (SELECT COALESCE(MAX(revision_number), 0) + 1
                     FROM page_revisions WHERE page_id = pages.id),
                title, markdown, ?, updated_at, ?, forum_topic_id, ?
         FROM pages WHERE id = ?
         RETURNING id",
    )
    .bind(author_id)
    .bind(comment)
    .bind(kind)
    .bind(page_id)
    .fetch_one(&mut **tx)
    .await?;
    page_metadata::snapshot_releases(tx, page_id, revision_id).await?;
    page_categories::snapshot(tx, page_id, revision_id).await
}

/// Data for one authorized edit or restore.
/// None for title or metadata means that part of the current snapshot is retained.
pub struct SnapshotUpdate<'a> {
    pub page_id: i64,
    pub title: Option<&'a str>,
    pub markdown: &'a str,
    pub prepared: Option<&'a PreparedRender<'a>>,
    pub metadata: Option<&'a PageMetadata>,
    pub author_id: i64,
    pub comment: Option<&'a str>,
}

/// Apply an edit or restore after the caller has serialized and authorized the write.
pub async fn update_snapshot(
    tx: &mut Transaction<'_, Sqlite>,
    update: SnapshotUpdate<'_>,
) -> Result<bool, AppError> {
    let SnapshotUpdate { page_id, title, markdown, prepared, metadata, author_id, comment } = update;
    let (old_title, old_markdown, cache_current) = sqlx::query_as::<_, (String, String, bool)>(
        "SELECT title, markdown,
                COALESCE(render_version = ? AND html IS NOT NULL AND toc_html IS NOT NULL, 0)
         FROM pages WHERE id = ?",
    )
    .bind(RENDER_VERSION)
    .bind(page_id)
    .fetch_one(&mut **tx)
    .await?;
    let title = title.unwrap_or(&old_title);
    let metadata_changed = match metadata {
        Some(value) => &page_metadata::load_current(tx, page_id).await? != value,
        None => false,
    };

    if title == old_title.as_str() && markdown == old_markdown.as_str() && !metadata_changed {
        return Ok(false);
    }

    if markdown != old_markdown.as_str() || !cache_current {
        // The preflight rendering is usable only for this exact source;
        // the authoritative check is under the serialized write guard.
        let fallback;
        let prepared = if let Some(value) = prepared.filter(|value| value.markdown() == markdown) {
            value
        } else {
            fallback = PreparedRender::new(markdown)?;
            &fallback
        };
        sqlx::query(
            "UPDATE pages SET title = ?, markdown = ?, html = ?, toc_html = ?,
             render_version = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
            .bind(title)
            .bind(markdown)
            .bind(prepared.html())
            .bind(prepared.toc_html())
            .bind(RENDER_VERSION)
            .bind(page_id)
            .execute(&mut **tx)
            .await?;
        prepared.sync_attachment_references(tx, page_id).await?;
    } else {
        // Categories, title, forum and releases are not renderer inputs.
        // Leave the entire valid cache and reference index untouched.
        sqlx::query("UPDATE pages SET title = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
            .bind(title)
            .bind(page_id)
            .execute(&mut **tx)
            .await?;
    }

    if let Some(value) = metadata.filter(|_| metadata_changed) {
        page_metadata::replace_current(tx, page_id, value).await?;
    }

    append_revision(tx, page_id, author_id, comment).await?;
    Ok(true)
}
