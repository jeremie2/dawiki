//! Prepare a sanitized rendering tied to the exact canonical Markdown.

use crate::{
    attachment_refs,
    attachments::{self, MediaReference},
    error::AppError,
    markdown::{render_markdown, RenderedMarkdown},
};
use sqlx::{Sqlite, Transaction};

/// Version of the complete derived bundle: HTML, TOC and attachment references.
/// Increment when any of the rendering/indexing rules change.
pub const RENDER_VERSION: i64 = 2;

/// Keep the source and its derived output together so snapshot writes cannot
/// accidentally pair new Markdown with a rendering prepared from another page.
pub struct PreparedRender<'a> {
    markdown: &'a str,
    rendered: RenderedMarkdown,
    references: Vec<MediaReference>,
}

impl<'a> PreparedRender<'a> {
    pub fn new(markdown: &'a str) -> Result<Self, AppError> {
        let rendered = render_markdown(markdown)?;
        let references = attachment_refs::extract(&rendered.html);
        Ok(Self { markdown, rendered, references })
    }

    pub fn markdown(&self) -> &str {
        self.markdown
    }

    pub fn html(&self) -> &str {
        &self.rendered.html
    }

    pub fn toc_html(&self) -> &str {
        &self.rendered.toc_html
    }

    /// The caller publishes this index in the same transaction as the cache
    /// and canonical page snapshot. Repeated URLs are represented only once.
    pub async fn sync_attachment_references(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        page_id: i64,
    ) -> Result<(), sqlx::Error> {
        attachments::replace_references(tx, page_id, &self.references).await
    }
}

/// Result of an explicit maintenance run, not a change to editorial history.
#[derive(Debug, PartialEq, Eq)]
pub struct RebuildReport {
    pub selected: usize,
    pub updated: usize,
    pub skipped: usize,
    pub remaining: i64,
}

/// Update the derived bundle atomically if the source is still exactly the one
/// used to generate it. No revision or editorial timestamp is written.
async fn store_rebuilt(
    database: &sqlx::SqlitePool,
    page_id: i64,
    prepared: &PreparedRender<'_>,
    force: bool,
) -> Result<bool, sqlx::Error> {
    let mut tx = database.begin().await?;
    let result = sqlx::query(
        "UPDATE pages SET html = ?, toc_html = ?, render_version = ?
         WHERE id = ? AND markdown = ?
           AND (? OR render_version IS NOT ? OR html IS NULL OR toc_html IS NULL)",
    )
    .bind(prepared.html())
    .bind(prepared.toc_html())
    .bind(RENDER_VERSION)
    .bind(page_id)
    .bind(prepared.markdown())
    .bind(force)
    .bind(RENDER_VERSION)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    prepared.sync_attachment_references(&mut tx, page_id).await?;
    tx.commit().await?;
    Ok(true)
}

/// Rebuild missing or obsolete current-page caches, or all caches with force.
/// Run with the server stopped. The guarded write also prevents publishing a
/// rendering of Markdown changed by another writer during this operation.
/// Only IDs are kept in memory; Markdown/output is processed one page at a time.
/// An interrupted run leaves completed pages valid and can be safely repeated.
pub async fn rebuild(
    database: &sqlx::SqlitePool,
    force: bool,
) -> Result<RebuildReport, AppError> {
    let ids = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM pages
         WHERE ? OR render_version IS NOT ? OR html IS NULL OR toc_html IS NULL
         ORDER BY id",
    )
    .bind(force)
    .bind(RENDER_VERSION)
    .fetch_all(database)
    .await?;

    let mut report = RebuildReport {
        selected: ids.len(),
        updated: 0,
        skipped: 0,
        remaining: 0,
    };
    for id in ids {
        let markdown = sqlx::query_scalar::<_, String>(
            "SELECT markdown FROM pages WHERE id = ?
             AND (? OR render_version IS NOT ? OR html IS NULL OR toc_html IS NULL)",
        )
        .bind(id)
        .bind(force)
        .bind(RENDER_VERSION)
        .fetch_optional(database)
        .await?;
        let Some(markdown) = markdown else {
            report.skipped += 1;
            continue;
        };
        let prepared = PreparedRender::new(&markdown)?;
        if store_rebuilt(database, id, &prepared, force).await? {
            report.updated += 1;
        } else {
            report.skipped += 1;
        }
    }

    report.remaining = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pages
         WHERE render_version IS NOT ? OR html IS NULL OR toc_html IS NULL",
    )
    .bind(RENDER_VERSION)
    .fetch_one(database)
    .await?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn database() -> sqlx::SqlitePool {
        let database = SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&database).await.unwrap();
        database
    }

    async fn insert(database: &sqlx::SqlitePool, id: i64, markdown: &str) {
        sqlx::query(
            "INSERT INTO pages (id,path,title,markdown,created_at,updated_at)
             VALUES (?,?,?,?,'2020-01-01','2020-02-01')",
        )
        .bind(id).bind(format!("Page{id}")).bind(format!("Page {id}")).bind(markdown)
        .execute(database).await.unwrap();
        sqlx::query(
            "INSERT INTO page_revisions (page_id,revision_number,title,markdown,created_at)
             SELECT id,1,title,markdown,updated_at FROM pages WHERE id=?",
        ).bind(id).execute(database).await.unwrap();
    }

    async fn cache(database: &sqlx::SqlitePool, id: i64) -> (Option<String>, Option<String>, Option<i64>) {
        sqlx::query_as("SELECT html,toc_html,render_version FROM pages WHERE id=?")
            .bind(id).fetch_one(database).await.unwrap()
    }

    async fn assert_render(database: &sqlx::SqlitePool, id: i64, markdown: &str) {
        let rendered = render_markdown(markdown).unwrap();
        assert_eq!(cache(database, id).await,
            (Some(rendered.html), Some(rendered.toc_html), Some(RENDER_VERSION)));
    }

    #[tokio::test]
    async fn rebuild_missing_and_obsolete_is_idempotent_and_force_repairs_all() {
        let db = database().await;
        let first = "[IND-3]\n\n# Titolo\n\n## Sezione\n\n<script>alert(1)</script>";
        insert(&db, 1, first).await;
        insert(&db, 2, "").await;
        insert(&db, 3, "Già presente").await;
        sqlx::query("UPDATE pages SET html='old',toc_html='old',render_version=? WHERE id=2")
            .bind(RENDER_VERSION + 1).execute(&db).await.unwrap();
        // Artificial valid-version marker to prove the normal run leaves it alone.
        sqlx::query("UPDATE pages SET html='<p>MARKER</p>',toc_html='',render_version=? WHERE id=3")
            .bind(RENDER_VERSION).execute(&db).await.unwrap();
        let marker = cache(&db, 3).await;

        sqlx::query("INSERT INTO users(id,nickname,email,role) VALUES (1,'test','test@example.invalid','user')")
            .execute(&db).await.unwrap();
        sqlx::query("UPDATE pages SET is_protected=1,forum_topic_id=123 WHERE id=1")
            .execute(&db).await.unwrap();
        sqlx::query("UPDATE page_revisions SET forum_topic_id=123 WHERE page_id=1")
            .execute(&db).await.unwrap();
        sqlx::query("INSERT INTO page_ubuntu_releases VALUES (1,'24.04')")
            .execute(&db).await.unwrap();
        sqlx::query("INSERT INTO page_edit_locks(page_id,user_id,lock_token_hash,base_revision,expires_at)
            VALUES (1,1,?,1,'2099-01-01')")
            .bind("a".repeat(64)).execute(&db).await.unwrap();

        // A maintenance run may update only the three cache columns.
        sqlx::query("CREATE TRIGGER forbid_editorial_changes
            BEFORE UPDATE OF path,title,markdown,created_at,updated_at,is_protected,forum_topic_id ON pages
            BEGIN SELECT RAISE(ABORT,'editorial write'); END")
            .execute(&db).await.unwrap();
        sqlx::query("CREATE TRIGGER forbid_new_revision BEFORE INSERT ON page_revisions
            BEGIN SELECT RAISE(ABORT,'unexpected revision'); END")
            .execute(&db).await.unwrap();

        let report = rebuild(&db, false).await.unwrap();
        assert_eq!(report, RebuildReport { selected: 2, updated: 2, skipped: 0, remaining: 0 });
        assert_render(&db, 1, first).await;
        assert_render(&db, 2, "").await;
        assert_eq!(cache(&db, 3).await, marker);
        assert!(!cache(&db, 1).await.0.unwrap().contains("<script"));

        assert_eq!(rebuild(&db, false).await.unwrap(),
            RebuildReport { selected: 0, updated: 0, skipped: 0, remaining: 0 });
        assert_eq!(rebuild(&db, true).await.unwrap(),
            RebuildReport { selected: 3, updated: 3, skipped: 0, remaining: 0 });
        assert_render(&db, 3, "Già presente").await;

        let dates: Vec<String> = sqlx::query_scalar("SELECT updated_at FROM pages ORDER BY id")
            .fetch_all(&db).await.unwrap();
        assert_eq!(dates, vec!["2020-02-01".to_string(); 3]);
        let revisions: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT page_id,revision_number,markdown FROM page_revisions ORDER BY page_id"
        ).fetch_all(&db).await.unwrap();
        assert_eq!(revisions, vec![(1,1,first.to_string()),(2,1,String::new()),(3,1,"Già presente".to_string())]);
        let protection: (i64, Option<i64>) = sqlx::query_as("SELECT is_protected,forum_topic_id FROM pages WHERE id=1")
            .fetch_one(&db).await.unwrap();
        assert_eq!(protection, (1, Some(123)));
        let version: String = sqlx::query_scalar("SELECT version FROM page_ubuntu_releases WHERE page_id=1")
            .fetch_one(&db).await.unwrap();
        assert_eq!(version, "24.04");
        let locks: i64 = sqlx::query_scalar("SELECT count(*) FROM page_edit_locks")
            .fetch_one(&db).await.unwrap();
        assert_eq!(locks, 1);
    }

    #[tokio::test]
    async fn rebuild_guard_rejects_changed_source_and_already_valid_cache() {
        let db = database().await;
        insert(&db, 1, "old").await;
        let old = PreparedRender::new("old").unwrap();
        let current = PreparedRender::new("new").unwrap();
        sqlx::query("UPDATE pages SET markdown='new' WHERE id=1").execute(&db).await.unwrap();
        assert!(!store_rebuilt(&db, 1, &old, false).await.unwrap());
        assert!(!store_rebuilt(&db, 1, &old, true).await.unwrap());
        assert_eq!(cache(&db, 1).await, (None, None, None));
        assert!(store_rebuilt(&db, 1, &current, false).await.unwrap());
        assert!(!store_rebuilt(&db, 1, &current, false).await.unwrap());
        assert_render(&db, 1, "new").await;
    }

    #[tokio::test]
    async fn version_upgrade_rebuilds_reference_index_and_rolls_back_on_insert_failure() {
        let db = database().await;
        insert(&db, 1, "![a](/~media/12/a.png)\n\n![duplicate](/~media/12/a.png)").await;
        insert(&db, 2, "[file](/~media/99/missing.png)").await;
        sqlx::query("UPDATE pages SET html='old',toc_html='',render_version=1")
            .execute(&db).await.unwrap();
        sqlx::query("INSERT INTO attachment_references VALUES(1,11,'obsolete.png')")
            .execute(&db).await.unwrap();
        let initial_cache = cache(&db, 1).await;
        sqlx::query("CREATE TRIGGER fail_reference BEFORE INSERT ON attachment_references
            WHEN NEW.page_id=1 BEGIN SELECT RAISE(ABORT,'reference failure'); END")
            .execute(&db).await.unwrap();
        assert!(rebuild(&db, false).await.is_err());
        assert_eq!(cache(&db, 1).await, initial_cache);
        let old: Vec<(i64, String)> = sqlx::query_as(
            "SELECT attachment_id,file_name FROM attachment_references WHERE page_id=1",
        ).fetch_all(&db).await.unwrap();
        assert_eq!(old, vec![(11, "obsolete.png".to_owned())]);
        sqlx::query("DROP TRIGGER fail_reference").execute(&db).await.unwrap();

        let report = rebuild(&db, false).await.unwrap();
        assert_eq!(report, RebuildReport { selected: 2, updated: 2, skipped: 0, remaining: 0 });
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT page_id,attachment_id,file_name FROM attachment_references ORDER BY page_id,attachment_id",
        ).fetch_all(&db).await.unwrap();
        assert_eq!(rows, vec![(1,12,"a.png".to_owned()), (2,99,"missing.png".to_owned())]);
        let dates: Vec<String> = sqlx::query_scalar("SELECT updated_at FROM pages ORDER BY id")
            .fetch_all(&db).await.unwrap();
        assert_eq!(dates, vec!["2020-02-01".to_string(); 2]);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM page_revisions")
            .fetch_one(&db).await.unwrap();
        assert_eq!(count, 2);
        let mut conn = db.acquire().await.unwrap();
        assert!(attachments::reference_index_complete(&mut conn, RENDER_VERSION).await.unwrap());
        drop(conn);
        assert_eq!(rebuild(&db, false).await.unwrap().selected, 0);
    }

    #[tokio::test]
    async fn rebuild_can_resume_after_error() {
        let db = database().await;
        insert(&db, 1, "first").await;
        insert(&db, 2, "second").await;
        sqlx::query("CREATE TRIGGER fail_second BEFORE UPDATE OF html ON pages
            WHEN NEW.id=2 BEGIN SELECT RAISE(ABORT,'test failure'); END")
            .execute(&db).await.unwrap();
        assert!(rebuild(&db, false).await.is_err());
        assert_render(&db, 1, "first").await;
        assert_eq!(cache(&db, 2).await, (None, None, None));
        sqlx::query("DROP TRIGGER fail_second").execute(&db).await.unwrap();
        assert_eq!(rebuild(&db, false).await.unwrap(),
            RebuildReport { selected: 1, updated: 1, skipped: 0, remaining: 0 });
        assert_render(&db, 2, "second").await;
    }
}
