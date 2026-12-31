//! Reversible trash/restore and staff-only permanent deletion. All actions
//! require a fresh authorized snapshot. Only an irrevocably pending trash
//! row may have its physical blob removed.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqlitePool};
use tokio::sync::Semaphore;

use crate::{
    attachment_publication::{self, PublishError},
    attachments::{self, Attachment, TrashedAttachment},
    media_storage::{self, MediaStorage},
    render_cache::RENDER_VERSION,
    moderation::SessionActor,
    revision_store,
};

// Restore reads an existing bounded blob before starting the write transaction.
static RESTORE_SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrashAction {
    Trash,
    Restore,
    Purge,
}

impl TrashAction {
    pub fn as_str(self) -> &'static str {
        match self { Self::Trash => "trash", Self::Restore => "restore", Self::Purge => "purge" }
    }
}

/// Proof submitted for a specific trash, restore or purge snapshot.
pub struct TrashConfirmation<'a> {
    pub scope: &'a str,
    pub token: &'a str,
}

pub struct TrashPreview {
    pub token: String,
    pub file_name: String,
    pub used_by: Vec<(i64, String)>,
    pub active: bool,
    pub size_bytes: i64,
    pub pending: bool,
}

struct Snapshot {
    attachment: Attachment,
    discarded: Option<TrashedAttachment>,
    preview: TrashPreview,
}

pub(crate) async fn staff_allowed(
    connection: &mut SqliteConnection,
    actor_id: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND role IN ('staff','admin'))",
    ).bind(actor_id).fetch_one(connection).await
}

async fn check_scope_permission(
    connection: &mut SqliteConnection,
    page_id: Option<i64>,
    actor_id: i64,
    purge: bool,
) -> Result<(), PublishError> {
    if let Some(page_id) = page_id {
        attachment_publication::check_permission(connection, page_id, actor_id).await?;
    }
    if (purge || page_id.is_none()) && !staff_allowed(connection, actor_id).await? {
        return Err(PublishError::Forbidden);
    }
    Ok(())
}

/// All metadata and references are obtained in one SQLite snapshot. The
/// requested ID is scoped to the owner; a trash ID is not an attachment ID.
async fn snapshot(
    connection: &mut SqliteConnection,
    page_id: Option<i64>,
    actor_id: i64,
    action: TrashAction,
    id: i64,
    scope: &str,
) -> Result<Snapshot, PublishError> {
    check_scope_permission(connection, page_id, actor_id, action == TrashAction::Purge).await?;
    if id <= 0 { return Err(PublishError::Conflict); }
    let attachment = match action {
        TrashAction::Trash => sqlx::query_as::<_, Attachment>(
            "SELECT * FROM attachments WHERE id=? AND owner_page_id IS ?",
        ).bind(id).bind(page_id).fetch_optional(&mut *connection).await?,
        TrashAction::Restore | TrashAction::Purge => sqlx::query_as::<_, Attachment>(
            "SELECT a.* FROM attachments a JOIN attachment_trash t ON t.attachment_id=a.id
             WHERE t.id=? AND a.owner_page_id IS ?",
        ).bind(id).bind(page_id).fetch_optional(&mut *connection).await?,
    }.ok_or(PublishError::Conflict)?;
    if media_storage::media_type(&attachment.file_name).is_none() {
        return Err(PublishError::InvalidName);
    }
    let discarded = match action {
        TrashAction::Trash => {
            if attachment.active_storage_key.is_none() { return Err(PublishError::Conflict); }
            None
        }
        TrashAction::Restore | TrashAction::Purge => Some(sqlx::query_as::<_, TrashedAttachment>(
            "SELECT * FROM attachment_trash WHERE id=? AND attachment_id=?",
        ).bind(id).bind(attachment.id).fetch_optional(&mut *connection).await?
            .ok_or(PublishError::Conflict)?),
    };
    let pending = discarded.as_ref().is_some_and(|file| file.purge_pending == 1);
    if action == TrashAction::Restore && pending {
        return Err(PublishError::Conflict);
    }
    if !attachments::reference_index_complete(connection, RENDER_VERSION).await? {
        return Err(PublishError::ReferenceIndexIncomplete);
    }
    let used_by = attachments::pages_using(connection, attachment.id, &attachment.file_name).await?;
    let size_bytes = match &discarded {
        Some(file) => file.size_bytes,
        None => attachment.active_size_bytes.ok_or(PublishError::InconsistentMetadata)?,
    };
    // Bind the operation, source row and immutable blob, current active blob,
    // owner, exact referring pages and private session scope. Do not expose keys.
    let bytes = serde_json::to_vec(&(
        "dawiki-trash-v1", action, page_id, attachment.id, &attachment.file_name,
        &attachment.active_storage_key,
        discarded.as_ref().map(|file| (file.id, &file.storage_key, file.purge_pending)),
        &used_by, scope,
    )).expect("serializable trash snapshot");
    let preview = TrashPreview {
        token: format!("{:x}", Sha256::digest(bytes)),
        file_name: attachment.file_name.clone(),
        used_by,
        active: attachment.active_storage_key.is_some(),
        size_bytes,
        pending,
    };
    Ok(Snapshot { attachment, discarded, preview })
}

async fn preview_scope(
    db: &SqlitePool,
    page_id: Option<i64>,
    actor_id: i64,
    action: TrashAction,
    id: i64,
    scope: &str,
) -> Result<TrashPreview, PublishError> {
    let mut tx = db.begin().await?;
    let state = snapshot(&mut tx, page_id, actor_id, action, id, scope).await?;
    tx.commit().await?;
    Ok(state.preview)
}

fn check_token(state: &Snapshot, token: &str) -> Result<(), PublishError> {
    if state.preview.token.as_str() == token { Ok(()) } else { Err(PublishError::Conflict) }
}

/// Validate the restored file before publication. It was fully decoded at
/// ingestion; check that it is still readable with the recorded size and MIME.
/// No lock is held during the blocking filesystem read. The write snapshot
/// below must match the same token. A concurrently confirmed purge marks the
/// row pending before unlinking, so restoration cannot publish it.
async fn check_blob(
    storage: &MediaStorage,
    attachment: &Attachment,
    discarded: &TrashedAttachment,
) -> Result<(), PublishError> {
    let kind = media_storage::media_type(&attachment.file_name).ok_or(PublishError::InvalidName)?;
    if kind != discarded.media_type.as_str() { return Err(PublishError::InconsistentMetadata); }
    let storage = storage.clone();
    let key = discarded.storage_key.clone();
    let size = discarded.size_bytes;
    let permit = RESTORE_SLOTS.acquire().await.expect("restore semaphore is never closed");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let data = storage.read(&key, size).map_err(PublishError::Storage)?;
        if !media_storage::matches_signature(kind, &data) {
            return Err(PublishError::InvalidImage);
        }
        Ok(())
    }).await.map_err(PublishError::Worker)?
}

/// Complete a marked purge with a second serialized transaction. Holding the
/// key reservation and SQLite write guard through unlink + directory fsync
/// prevents another worker from releasing/reusing the key during cleanup.
/// If the process stops here, the already-committed pending row survives.
async fn finish_purge(
    db: SqlitePool,
    storage: MediaStorage,
    page_id: Option<i64>,
    actor: SessionActor,
    id: i64,
    key: String,
) -> Result<(), PublishError> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    if !actor.can_contribute(&mut tx).await? { return Err(PublishError::Forbidden); }
    check_scope_permission(&mut tx, page_id, actor.user_id, true).await?;
    let row: Option<String> = sqlx::query_scalar(
        "SELECT t.storage_key FROM attachment_trash t JOIN attachments a ON a.id=t.attachment_id
         WHERE t.id=? AND a.owner_page_id IS ? AND t.purge_pending=1",
    ).bind(id).bind(page_id).fetch_optional(&mut *tx).await?;
    let Some(reserved_key) = row else {
        // Another completing worker may already have removed the row. Never
        // unlink using metadata that is no longer reserved.
        tx.commit().await?;
        return Ok(());
    };
    if reserved_key != key {
        return Err(PublishError::InconsistentMetadata);
    }
    let file_key = key.clone();
    tokio::task::spawn_blocking(move || storage.purge_pending_file(&file_key))
        .await.map_err(PublishError::Worker)?.map_err(PublishError::Storage)?;
    let removed = sqlx::query(
        "DELETE FROM attachment_trash WHERE id=? AND storage_key=? AND purge_pending=1",
    ).bind(id).bind(&key).execute(&mut *tx).await?.rows_affected();
    if removed != 1 { return Err(PublishError::InconsistentMetadata); }
    tx.commit().await.map_err(PublishError::CommitUncertain)?;
    Ok(())
}

async fn purge(
    db: &SqlitePool,
    storage: &MediaStorage,
    page_id: Option<i64>,
    actor: &SessionActor,
    id: i64,
    scope: &str,
    token: &str,
) -> Result<(), PublishError> {
    // First commit: revoke recoverability atomically, reserving the physical
    // key. A failed/uncertain commit must never be followed by an unlink.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    if !actor.can_contribute(&mut tx).await? { return Err(PublishError::Forbidden); }
    let actor_id = actor.user_id;
    let state = snapshot(&mut tx, page_id, actor_id, TrashAction::Purge, id, scope).await?;
    check_token(&state, token)?;
    let discarded = state.discarded.ok_or(PublishError::InconsistentMetadata)?;
    // With WAL+NORMAL, for example, an OS/power failure could lose a recently
    // acknowledged transaction. Never unlink after a non-durable marker.
    let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous").fetch_one(&mut *tx).await?;
    let journal: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(&mut *tx).await?;
    let durable = match journal.as_str() {
        "wal" => synchronous >= 2,
        "delete" | "truncate" | "persist" => synchronous >= 3,
        _ => false,
    };
    if !durable { return Err(PublishError::PurgeDurability); }
    if discarded.purge_pending == 0 {
        let changed = sqlx::query("UPDATE attachment_trash SET purge_pending=1 WHERE id=?")
            .bind(id).execute(&mut *tx).await?.rows_affected();
        if changed != 1 { return Err(PublishError::InconsistentMetadata); }
        // Log the first irreversible decision once, even if cleanup has to
        // be retried by another moderator. No active image or reference changes.
        if let Some(page_id) = page_id {
            revision_store::record_attachment_change(
                &mut tx, page_id, actor_id,
                &format!("Eliminazione definitiva allegato: {}", state.attachment.file_name),
            ).await?;
        }
    }
    tx.commit().await.map_err(PublishError::CommitUncertain)?;

    // Detached task: dropping the HTTP request cannot release the transaction
    // while the blocking unlink is still running. A process crash leaves the
    // pending row intact and a retry is safe even if the blob is already absent.
    let task = tokio::spawn(finish_purge(db.clone(), storage.clone(), page_id,
        (*actor).clone(), id, discarded.storage_key));
    match task.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            eprintln!("Eliminazione allegato {id} da verificare/completare: {error:?}");
            Err(PublishError::PurgePending)
        }
        Err(error) => {
            eprintln!("Eliminazione allegato {id} interrotta: {error}");
            Err(PublishError::PurgePending)
        }
    }
}

async fn apply_scope(
    db: &SqlitePool,
    storage: &MediaStorage,
    page_id: Option<i64>,
    actor: &SessionActor,
    action: TrashAction,
    id: i64,
    confirmation: TrashConfirmation<'_>,
) -> Result<(), PublishError> {
    let TrashConfirmation { scope, token } = confirmation;
    if action == TrashAction::Purge {
        return purge(db, storage, page_id, actor, id, scope, token).await;
    }
    let actor_id = actor.user_id;
    let state = {
        let mut tx = db.begin().await?;
        if !actor.can_contribute(&mut tx).await? { return Err(PublishError::Forbidden); }
        let state = snapshot(&mut tx, page_id, actor_id, action, id, scope).await?;
        check_token(&state, token)?;
        tx.commit().await?;
        state
    };
    if let Some(discarded) = &state.discarded {
        check_blob(storage, &state.attachment, discarded).await?;
    }

    // Recheck the permission, current active/trashed blob and usage after
    // possible concurrent changes. Serialize the entire metadata transition.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    if !actor.can_contribute(&mut tx).await? { return Err(PublishError::Forbidden); }
    let state = snapshot(&mut tx, page_id, actor_id, action, id, scope).await?;
    check_token(&state, token)?;
    let attachment = state.attachment;

    // Free the active key first; the cross-table uniqueness triggers forbid
    // the same key being active and trashed even temporarily.
    sqlx::query(
        "UPDATE attachments SET active_storage_key=NULL,active_media_type=NULL,
         active_size_bytes=NULL,active_uploaded_at=NULL,active_uploaded_by=NULL WHERE id=?",
    ).bind(attachment.id).execute(&mut *tx).await?;
    attachment_publication::record_discarded(&mut tx, &attachment, actor_id).await?;

    if let Some(discarded) = state.discarded {
        // A restored blob retains the original upload metadata. The revision
        // below records the actor and time of the restore itself.
        let removed = sqlx::query("DELETE FROM attachment_trash WHERE id=? AND purge_pending=0")
            .bind(discarded.id).execute(&mut *tx).await?.rows_affected();
        if removed != 1 { return Err(PublishError::InconsistentMetadata); }
        sqlx::query(
            "UPDATE attachments SET active_storage_key=?,active_media_type=?,
             active_size_bytes=?,active_uploaded_at=?,active_uploaded_by=? WHERE id=?",
        ).bind(discarded.storage_key).bind(discarded.media_type)
            .bind(discarded.size_bytes).bind(discarded.uploaded_at)
            .bind(discarded.uploaded_by).bind(attachment.id)
            .execute(&mut *tx).await?;
    }

    let verb = match action {
        TrashAction::Trash => "Cestinato",
        TrashAction::Restore => "Ripristinato",
        TrashAction::Purge => unreachable!("purge uses its own transaction"),
    };
    if let Some(page_id) = page_id {
        revision_store::record_attachment_change(
            &mut tx, page_id, actor_id, &format!("{verb} allegato: {}", attachment.file_name),
        ).await?;
    }
    // No files have been changed, so even an uncertain commit leaves all blobs
    // available. Do not try to undo a possibly committed metadata operation.
    tx.commit().await.map_err(PublishError::CommitUncertain)?;
    Ok(())
}

// Keep the existing page-owned API; the archive uses an explicitly
// different scope and always requires staff privileges.
pub async fn preview(
    db: &SqlitePool, page_id: i64, actor_id: i64, action: TrashAction, id: i64, scope: &str,
) -> Result<TrashPreview, PublishError> {
    preview_scope(db, Some(page_id), actor_id, action, id, scope).await
}

pub async fn archive_preview(
    db: &SqlitePool, actor_id: i64, action: TrashAction, id: i64, scope: &str,
) -> Result<TrashPreview, PublishError> {
    preview_scope(db, None, actor_id, action, id, scope).await
}

pub async fn apply(
    db: &SqlitePool, storage: &MediaStorage, page_id: i64, actor: &SessionActor,
    action: TrashAction, id: i64, confirmation: TrashConfirmation<'_>,
) -> Result<(), PublishError> {
    apply_scope(db, storage, Some(page_id), actor, action, id, confirmation).await
}

pub async fn archive_apply(
    db: &SqlitePool, storage: &MediaStorage, actor: &SessionActor,
    action: TrashAction, id: i64, confirmation: TrashConfirmation<'_>,
) -> Result<(), PublishError> {
    apply_scope(db, storage, None, actor, action, id, confirmation).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moderation::{seed_test_sessions, test_actor};
    use crate::{attachment_publication::{publish, ExpectedAttachment}, media_storage::TestDirectory};
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous};
    use std::{fs, io::Cursor};

    fn png(color: u8) -> Vec<u8> {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb([color, 1, 2])));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    async fn trash_rows(db: &SqlitePool, owner: i64) -> Vec<TrashedAttachment> {
        let mut conn = db.acquire().await.unwrap();
        attachments::list_trash(&mut conn, owner).await.unwrap()
    }

    #[tokio::test]
    async fn trash_restore_and_swap_preserve_identity_metadata_and_shared_usage() {
        let directory = TestDirectory::new();
        let storage = directory.storage(1024);
        let options = SqliteConnectOptions::new().filename(directory.0.join("wiki.db"))
            .create_if_missing(true).foreign_keys(true)
            .synchronous(SqliteSynchronous::Extra);
        let db = SqlitePoolOptions::new().max_connections(1)
            .connect_with(options).await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        sqlx::query("INSERT INTO users (id,nickname,email,role) VALUES
            (1,'user','user@example.invalid','user'),(2,'staff','staff@example.invalid','staff')")
            .execute(&db).await.unwrap();
        seed_test_sessions(&db).await;
        sqlx::query("INSERT INTO pages (id,path,title,markdown,is_protected,html,toc_html,render_version)
            VALUES (1,'Owner','Owner','test',0,'','',?),
            (2,'Protected','Protected','',1,'','',?),
            (3,'Guide','Guide','',0,'','',?)")
            .bind(RENDER_VERSION).bind(RENDER_VERSION).bind(RENDER_VERSION)
            .execute(&db).await.unwrap();
        let original = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, png(1)).await.unwrap();
        let id = original.id;
        sqlx::query("UPDATE attachments SET active_uploaded_at='2001-01-01 01:00:00' WHERE id=?")
            .bind(id).execute(&db).await.unwrap();
        let scope = "session-a";
        let stale = preview(&db, 1, 1, TrashAction::Trash, id, scope).await.unwrap();
        sqlx::query("INSERT INTO attachment_references(page_id,attachment_id,file_name) VALUES(3,?,'x.png')")
            .bind(id).execute(&db).await.unwrap();
        assert!(matches!(apply(&db, &storage, 1, &test_actor(1), TrashAction::Trash, id,
            TrashConfirmation { scope, token: &stale.token }).await,
            Err(PublishError::Conflict)));
        assert!(matches!(preview(&db, 2, 1, TrashAction::Trash, id, scope).await, Err(PublishError::Forbidden)));
        assert!(matches!(preview(&db, 2, 2, TrashAction::Trash, id, scope).await, Err(PublishError::Conflict)));
        let current = preview(&db, 1, 1, TrashAction::Trash, id, scope).await.unwrap();
        assert_eq!(current.used_by, vec![(3, "Guide".into())]);
        assert!(matches!(apply(&db, &storage, 1, &test_actor(1), TrashAction::Trash, id,
            TrashConfirmation { scope: "other-session", token: &current.token }).await,
            Err(PublishError::Conflict)));
        sqlx::query("UPDATE pages SET render_version=1 WHERE id=2").execute(&db).await.unwrap();
        assert!(matches!(apply(&db, &storage, 1, &test_actor(1), TrashAction::Trash, id,
            TrashConfirmation { scope, token: &current.token }).await,
            Err(PublishError::ReferenceIndexIncomplete)));
        sqlx::query("UPDATE pages SET render_version=? WHERE id=2").bind(RENDER_VERSION).execute(&db).await.unwrap();
        apply(&db, &storage, 1, &test_actor(1), TrashAction::Trash, id,
            TrashConfirmation { scope, token: &current.token }).await.unwrap();
        let active: Option<String> = sqlx::query_scalar("SELECT active_storage_key FROM attachments WHERE id=?")
            .bind(id).fetch_one(&db).await.unwrap();
        assert!(active.is_none());
        let rows = trash_rows(&db, 1).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].storage_key, original.storage_key);
        assert_eq!(rows[0].uploaded_at, "2001-01-01 01:00:00");
        assert_eq!(rows[0].trashed_by, Some(1));
        let old_id = rows[0].id;

        // A later upload of the same name reuses the attachment identity.
        let new = publish(&db, &storage, 1, &test_actor(2), "x.png", ExpectedAttachment::Empty, png(2)).await.unwrap();
        assert_eq!(new.id, id);
        let restore = preview(&db, 1, 1, TrashAction::Restore, old_id, scope).await.unwrap();
        assert!(restore.active);
        let old_path = directory.0.join("media").join(&original.storage_key);
        let backup_path = directory.0.join("test-backup");
        fs::rename(&old_path, &backup_path).unwrap();
        assert!(matches!(apply(&db, &storage, 1, &test_actor(1), TrashAction::Restore, old_id,
            TrashConfirmation { scope, token: &restore.token }).await,
            Err(PublishError::Storage(_))));
        fs::rename(&backup_path, &old_path).unwrap();
        assert_eq!(trash_rows(&db, 1).await.len(), 1);
        apply(&db, &storage, 1, &test_actor(1), TrashAction::Restore, old_id,
            TrashConfirmation { scope, token: &restore.token }).await.unwrap();
        let active: (String, String, i64) = sqlx::query_as(
            "SELECT active_storage_key,active_uploaded_at,active_uploaded_by FROM attachments WHERE id=?")
            .bind(id).fetch_one(&db).await.unwrap();
        assert_eq!(active, (original.storage_key.clone(), "2001-01-01 01:00:00".into(), 1));
        assert_eq!(storage.read(&original.storage_key, png(1).len() as i64).unwrap(), png(1));
        let rows = trash_rows(&db, 1).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].storage_key, new.storage_key);
        assert_eq!(rows[0].uploaded_by, Some(2));
        assert_eq!(rows[0].trashed_by, Some(1));
        assert!(matches!(apply(&db, &storage, 1, &test_actor(1), TrashAction::Restore, old_id,
            TrashConfirmation { scope, token: &restore.token }).await,
            Err(PublishError::Conflict)));
        let refs: i64 = sqlx::query_scalar("SELECT count(*) FROM attachment_references WHERE attachment_id=?")
            .bind(id).fetch_one(&db).await.unwrap();
        assert_eq!(refs, 1);
        let revisions: Vec<String> = sqlx::query_scalar(
            "SELECT comment FROM page_revisions WHERE page_id=1 AND revision_kind='attachment' ORDER BY revision_number")
            .fetch_all(&db).await.unwrap();
        assert_eq!(revisions, vec!["Aggiunto allegato: x.png", "Cestinato allegato: x.png",
            "Aggiunto allegato: x.png", "Ripristinato allegato: x.png"]);
        assert_eq!(fs::read_dir(directory.0.join("media")).unwrap().count(), 2);

        // Only staff may permanently delete. Simulate a filesystem failure
        // using a directory in place of the old blob (private test fixture).
        let purge_id = rows[0].id;
        assert!(matches!(preview(&db, 1, 1, TrashAction::Purge, purge_id, scope).await,
            Err(PublishError::Forbidden)));
        let old_restore = preview(&db, 1, 1, TrashAction::Restore, purge_id, scope).await.unwrap();
        let confirm = preview(&db, 1, 2, TrashAction::Purge, purge_id, "staff-session").await.unwrap();
        assert!(!confirm.pending);
        sqlx::query("UPDATE users SET role='user' WHERE id=2").execute(&db).await.unwrap();
        assert!(matches!(apply(&db, &storage, 1, &test_actor(2), TrashAction::Purge, purge_id,
            TrashConfirmation { scope: "staff-session", token: &confirm.token }).await, Err(PublishError::Forbidden)));
        sqlx::query("UPDATE users SET role='staff' WHERE id=2").execute(&db).await.unwrap();
        let new_path = directory.0.join("media").join(&new.storage_key);
        sqlx::query("PRAGMA synchronous=NORMAL").execute(&db).await.unwrap();
        assert!(matches!(apply(&db, &storage, 1, &test_actor(2), TrashAction::Purge, purge_id,
            TrashConfirmation { scope: "staff-session", token: &confirm.token }).await, Err(PublishError::PurgeDurability)));
        assert_eq!(trash_rows(&db, 1).await[0].purge_pending, 0);
        assert!(new_path.is_file());
        sqlx::query("PRAGMA synchronous=EXTRA").execute(&db).await.unwrap();
        fs::rename(&new_path, &backup_path).unwrap();
        fs::create_dir(&new_path).unwrap();
        assert!(matches!(apply(&db, &storage, 1, &test_actor(2), TrashAction::Purge, purge_id,
            TrashConfirmation { scope: "staff-session", token: &confirm.token }).await, Err(PublishError::PurgePending)));
        let pending = trash_rows(&db, 1).await;
        assert_eq!(pending[0].purge_pending, 1);
        assert!(new_path.is_dir());
        assert!(matches!(preview(&db, 1, 1, TrashAction::Restore, purge_id, scope).await,
            Err(PublishError::Conflict)));
        assert!(matches!(apply(&db, &storage, 1, &test_actor(1), TrashAction::Restore, purge_id,
            TrashConfirmation { scope, token: &old_restore.token }).await, Err(PublishError::Conflict)));
        assert!(matches!(apply(&db, &storage, 1, &test_actor(2), TrashAction::Purge, purge_id,
            TrashConfirmation { scope: "staff-session", token: &confirm.token }).await, Err(PublishError::Conflict)));
        // Complete after correcting the filesystem issue. Exactly one
        // attachment revision even with a failed first attempt and retry.
        fs::remove_dir(&new_path).unwrap();
        fs::rename(&backup_path, &new_path).unwrap();
        let retry = preview(&db, 1, 2, TrashAction::Purge, purge_id, "staff-session").await.unwrap();
        assert!(retry.pending);
        apply(&db, &storage, 1, &test_actor(2), TrashAction::Purge, purge_id,
            TrashConfirmation { scope: "staff-session", token: &retry.token }).await.unwrap();
        assert!(!new_path.exists());
        assert!(trash_rows(&db, 1).await.is_empty());
        assert_eq!(storage.read(&original.storage_key, png(1).len() as i64).unwrap(), png(1));
        assert_eq!(fs::read_dir(directory.0.join("media")).unwrap().count(), 1);
        let last: (i64, String) = sqlx::query_as(
            "SELECT author_id,comment FROM page_revisions WHERE page_id=1 ORDER BY revision_number DESC LIMIT 1")
            .fetch_one(&db).await.unwrap();
        assert_eq!(last, (2, "Eliminazione definitiva allegato: x.png".into()));
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM page_revisions WHERE page_id=1")
            .fetch_one(&db).await.unwrap();
        assert_eq!(count, 5);
        let refs: i64 = sqlx::query_scalar("SELECT count(*) FROM attachment_references WHERE attachment_id=?")
            .bind(id).fetch_one(&db).await.unwrap();
        assert_eq!(refs, 1);
        db.close().await;
    }
}
