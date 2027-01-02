//! Validated image publication and conservative replacement.
//! The HTTP handler authenticates the session, verifies CSRF, enforces
//! multipart/body limits and passes the exact authenticated session.
use std::{io, io::Cursor};

use image::{
    AnimationDecoder, Frames, ImageDecoder, ImageFormat, ImageReader, Limits,
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
};
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};
use tokio::sync::Semaphore;

use crate::{
    attachments::{self, Attachment},
    render_cache::RENDER_VERSION,
    media_storage::{self, MediaStorage},
    moderation::SessionActor,
    revision_store,
};

const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_FRAME_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_FRAMES: usize = 120;
const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;

// Keep expensive decode + storage operations bounded even if future requests
// arrive concurrently. The permit is moved into the blocking task so request
// cancellation cannot release it while decoding is still running.
static VALIDATION_SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Debug)]
pub enum PublishError {
    InvalidName,
    InvalidImage,
    ImageLimits,
    UploadSize,
    PageNotFound,
    Forbidden,
    Conflict,
    ReferenceIndexIncomplete,
    /// A confirmed irreversible deletion needs retry/verification.
    PurgePending,
    /// Unsafe database durability settings; do not mark or unlink.
    PurgeDurability,
    Storage(io::Error),
    Database(sqlx::Error),
    Worker(tokio::task::JoinError),
    /// Leave the new blob intact: a failed COMMIT may have an uncertain outcome.
    CommitUncertain(sqlx::Error),
    InconsistentMetadata,
}

impl From<sqlx::Error> for PublishError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// A submitted replacement token and the authenticated session scope it binds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementConfirmation {
    pub token: String,
    pub session_scope: String,
}

/// The confirmation must describe the file actually shown to the user.
/// "Empty" allows the identity to be absent OR to have no active file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedAttachment {
    Empty,
    #[cfg(test)]
    Replace {
        attachment_id: i64,
        active_storage_key: String,
    },
    Confirmed(ReplacementConfirmation),
}

#[derive(Debug, PartialEq, Eq)]
pub struct PublishedAttachment {
    pub id: i64,
    pub file_name: String,
    pub replaced: bool,
    pub storage_key: String,
}

struct PreparedFile {
    key: String,
    media_type: &'static str,
    size: i64,
}

fn decoder_error(error: image::ImageError) -> PublishError {
    if matches!(error, image::ImageError::Limits(_)) {
        PublishError::ImageLimits
    } else {
        PublishError::InvalidImage
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    // Not all codecs enforce allocation limits strictly. Independently bound
    // decoded dimensions, output size and animation work below.
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

fn pixels(width: u32, height: u32) -> Result<u64, PublishError> {
    let count = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || count > MAX_PIXELS {
        return Err(PublishError::ImageLimits);
    }
    Ok(count)
}

fn decode_still(decoder: impl ImageDecoder) -> Result<(), PublishError> {
    let (width, height) = decoder.dimensions();
    pixels(width, height)?;
    let total = decoder.total_bytes();
    if total == 0 || total > MAX_DECODE_BYTES {
        return Err(PublishError::ImageLimits);
    }
    let size = usize::try_from(total).map_err(|_| PublishError::ImageLimits)?;
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(size).map_err(|_| PublishError::ImageLimits)?;
    buffer.resize(size, 0);
    decoder.read_image(&mut buffer).map_err(decoder_error)
}

fn decode_frames(frames: Frames<'_>, canvas_pixels: u64) -> Result<(), PublishError> {
    let mut count = 0usize;
    for frame in frames {
        count += 1;
        if count > MAX_FRAMES || (count as u64) * canvas_pixels > MAX_FRAME_PIXELS {
            return Err(PublishError::ImageLimits);
        }
        let frame = frame.map_err(decoder_error)?;
        pixels(frame.buffer().width(), frame.buffer().height())?;
        // Drop each decoded frame rather than collecting the whole animation.
    }
    if count == 0 {
        return Err(PublishError::InvalidImage);
    }
    Ok(())
}

fn decoder_format(media_type: &str) -> Result<ImageFormat, PublishError> {
    match media_type {
        "image/png" => Ok(ImageFormat::Png),
        "image/jpeg" => Ok(ImageFormat::Jpeg),
        "image/gif" => Ok(ImageFormat::Gif),
        "image/webp" => Ok(ImageFormat::WebP),
        _ => Err(PublishError::InvalidName),
    }
}

/// Reject common truncated files and appended payloads. This is supplementary
/// to decoding, not a general guarantee that arbitrary metadata is harmless.
fn valid_ending(format: ImageFormat, data: &[u8]) -> bool {
    match format {
        ImageFormat::Png => data.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"),
        ImageFormat::Jpeg => data.ends_with(b"\xff\xd9"),
        ImageFormat::Gif => data.ends_with(b";"),
        ImageFormat::WebP => {
            data.get(4..8).and_then(|b| <[u8; 4]>::try_from(b).ok())
                .is_some_and(|b| u64::from(u32::from_le_bytes(b)) + 8 == data.len() as u64)
        }
        _ => false,
    }
}

/// Decode the allowed image, with bounded output and animation work. Keep
/// original compressed bytes (no quality loss or image re-encoding).
/// APNG is intentionally not accepted in this initial implementation.
fn validate_image(file_name: &str, data: &[u8]) -> Result<&'static str, PublishError> {
    let media_type = media_storage::media_type(file_name).ok_or(PublishError::InvalidName)?;
    let format = decoder_format(media_type)?;
    if !media_storage::matches_signature(media_type, data) || !valid_ending(format, data) {
        return Err(PublishError::InvalidImage);
    }
    if image::guess_format(data).map_err(decoder_error)? != format {
        return Err(PublishError::InvalidImage);
    }

    match format {
        ImageFormat::Png => {
            let decoder = PngDecoder::with_limits(Cursor::new(data), limits()).map_err(decoder_error)?;
            if decoder.is_apng().map_err(decoder_error)? {
                return Err(PublishError::InvalidImage);
            }
            decode_still(decoder)?;
        }
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(data)).map_err(decoder_error)?;
            decoder.set_limits(limits()).map_err(decoder_error)?;
            let (width, height) = decoder.dimensions();
            let canvas_pixels = pixels(width, height)?;
            decode_frames(decoder.into_frames(), canvas_pixels)?;
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(data)).map_err(decoder_error)?;
            decoder.set_limits(limits()).map_err(decoder_error)?;
            let (width, height) = decoder.dimensions();
            let canvas_pixels = pixels(width, height)?;
            if decoder.has_animation() {
                decode_frames(decoder.into_frames(), canvas_pixels)?;
            } else {
                decode_still(decoder)?;
            }
        }
        ImageFormat::Jpeg => {
            let mut reader = ImageReader::with_format(Cursor::new(data), format);
            reader.limits(limits());
            decode_still(reader.into_decoder().map_err(decoder_error)?)?;
        }
        _ => return Err(PublishError::InvalidImage),
    }

    Ok(media_type)
}

/// The route will resolve the authenticated actor; this check reads the current
/// role from the database, rather than trusting a role from a request/form.
/// Repeat inside the write transaction after potentially expensive decoding.
pub(crate) async fn check_permission(
    connection: &mut SqliteConnection,
    page_id: i64,
    actor_id: i64,
) -> Result<(), PublishError> {
    let page = sqlx::query_as::<_, (i64, Option<String>)>(
        "SELECT p.effective_write_restricted, (SELECT role FROM users WHERE id = ?)
         FROM pages p WHERE p.id = ?",
    ).bind(actor_id).bind(page_id).fetch_optional(connection).await?;
    let Some((restricted, role)) = page else { return Err(PublishError::PageNotFound); };
    match role.as_deref() {
        Some("staff" | "admin") => Ok(()),
        Some("user") if restricted == 0 => Ok(()),
        _ => Err(PublishError::Forbidden),
    }
}

async fn find_owned(
    connection: &mut SqliteConnection,
    page_id: i64,
    file_name: &str,
) -> Result<Option<Attachment>, PublishError> {
    Ok(sqlx::query_as::<_, Attachment>(
        "SELECT * FROM attachments WHERE owner_page_id = ? AND file_name = ?",
    ).bind(page_id).bind(file_name).fetch_optional(connection).await?)
}

/// A preview is an optimistic-concurrency snapshot, never a storage locator.
pub struct ReplacementPreview {
    pub token: String,
    pub used_by: Vec<(i64, String)>,
}

async fn preview_on(
    connection: &mut SqliteConnection,
    current: &Attachment,
    session_scope: &str,
) -> Result<ReplacementPreview, PublishError> {
    // A detached identity can also be reactivated after all older files
    // have been purged. The exact inactive state is then part of the token.
    let key = current.active_storage_key.as_ref();
    if key.is_none() && current.owner_page_id.is_some() {
        return Err(PublishError::Conflict);
    }
    if !attachments::reference_index_complete(connection, RENDER_VERSION).await? {
        return Err(PublishError::ReferenceIndexIncomplete);
    }
    let used_by = attachments::pages_using(connection, current.id, &current.file_name).await?;
    // The fingerprint binds the owner, active immutable blob, exact sorted set
    // of referring page IDs/paths and a private session-specific scope.
    // JSON makes tuple boundaries unambiguous. Neither secret is sent to the
    // browser. This is a concurrency guard, not a substitute for authorization.
    let bytes = serde_json::to_vec(&(
        "dawiki-replacement-v1", current.owner_page_id, current.id,
        &current.file_name, &used_by, key, session_scope,
    )).expect("serializable replacement snapshot");
    let mut digest = Sha256::new();
    digest.update(bytes);
    if current.owner_page_id.is_none() {
        // An inactive archive identity may acquire a new file and then
        // return to the inactive state. Bind the available previous versions
        // too, so such a transition invalidates an old reactivation form.
        let archive_versions: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT id,storage_key,purge_pending FROM attachment_trash WHERE attachment_id=? ORDER BY id",
        ).bind(current.id).fetch_all(&mut *connection).await?;
        digest.update(serde_json::to_vec(&archive_versions).expect("serializable archive snapshot"));
    }
    let token = format!("{:x}", digest.finalize());
    Ok(ReplacementPreview { token, used_by })
}

/// Capture a consistent read snapshot for the confirmation dialog.
pub async fn replacement_preview(
    database: &SqlitePool,
    page_id: i64,
    actor_id: i64,
    file_name: &str,
    session_scope: &str,
) -> Result<ReplacementPreview, PublishError> {
    let mut tx = database.begin().await?;
    check_permission(&mut tx, page_id, actor_id).await?;
    let current = find_owned(&mut tx, page_id, file_name).await?
        .ok_or(PublishError::Conflict)?;
    let preview = preview_on(&mut tx, &current, session_scope).await?;
    tx.commit().await?;
    Ok(preview)
}

#[derive(Clone, Copy)]
enum Target {
    Page(i64),
    Detached(i64),
}

/// Archive access is never derived from a page route or filename alone.
async fn resolve_target(
    connection: &mut SqliteConnection, target: Target, actor_id: i64, file_name: &str,
) -> Result<Option<Attachment>, PublishError> {
    match target {
        Target::Page(page_id) => {
            check_permission(connection, page_id, actor_id).await?;
            find_owned(connection, page_id, file_name).await
        }
        Target::Detached(id) => {
            if !crate::attachment_trash::staff_allowed(connection, actor_id).await? {
                return Err(PublishError::Forbidden);
            }
            let file = sqlx::query_as::<_, Attachment>(
                "SELECT * FROM attachments WHERE id=? AND owner_page_id IS NULL",
            ).bind(id).fetch_optional(connection).await?.ok_or(PublishError::Conflict)?;
            if file.file_name != file_name { return Err(PublishError::InvalidName); }
            Ok(Some(file))
        }
    }
}

pub async fn archive_replacement_preview(
    database: &SqlitePool, actor_id: i64, id: i64, session_scope: &str,
) -> Result<(Attachment, ReplacementPreview), PublishError> {
    let mut tx = database.begin().await?;
    if !crate::attachment_trash::staff_allowed(&mut tx, actor_id).await? {
        return Err(PublishError::Forbidden);
    }
    let file = sqlx::query_as::<_, Attachment>(
        "SELECT * FROM attachments WHERE id=? AND owner_page_id IS NULL",
    ).bind(id).fetch_optional(&mut *tx).await?.ok_or(PublishError::Conflict)?;
    if media_storage::media_type(&file.file_name).is_none() {
        return Err(PublishError::InvalidName);
    }
    let preview = preview_on(&mut tx, &file, session_scope).await?;
    tx.commit().await?;
    Ok((file, preview))
}

async fn check_expected(
    connection: &mut SqliteConnection,
    current: Option<&Attachment>,
    expected: &ExpectedAttachment,
) -> Result<(), PublishError> {
    match expected {
        ExpectedAttachment::Empty if current.and_then(|a| a.active_storage_key.as_ref()).is_none() => Ok(()),
        #[cfg(test)]
        ExpectedAttachment::Replace { attachment_id, active_storage_key }
            if current.is_some_and(|a| a.id == *attachment_id
                && a.active_storage_key.as_ref() == Some(active_storage_key)) => Ok(()),
        ExpectedAttachment::Confirmed(ReplacementConfirmation { token, session_scope }) => {
            let current = current.ok_or(PublishError::Conflict)?;
            let preview = preview_on(connection, current, session_scope).await?;
            if preview.token == *token { Ok(()) } else { Err(PublishError::Conflict) }
        }
        _ => Err(PublishError::Conflict),
    }
}

/// Record an old active blob after its key has been freed by the same
/// transaction. Used by overwrite, voluntary trash and restore/swap.
pub(crate) async fn record_discarded(
    tx: &mut Transaction<'_, Sqlite>,
    old: &Attachment,
    actor_id: i64,
) -> Result<bool, PublishError> {
    let Some(key) = &old.active_storage_key else { return Ok(false); };
    let (Some(media_type), Some(size), Some(uploaded_at)) =
        (&old.active_media_type, old.active_size_bytes, &old.active_uploaded_at)
    else { return Err(PublishError::InconsistentMetadata); };
    sqlx::query(
        "INSERT INTO attachment_trash
         (attachment_id, storage_key, media_type, size_bytes, uploaded_at, uploaded_by, trashed_by)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    ).bind(old.id).bind(key).bind(media_type).bind(size).bind(uploaded_at)
        .bind(old.active_uploaded_by).bind(actor_id).execute(&mut **tx).await?;
    Ok(true)
}

async fn write_metadata(
    tx: &mut Transaction<'_, Sqlite>,
    target: Target,
    actor: &SessionActor,
    file_name: &str,
    expected: &ExpectedAttachment,
    prepared: &PreparedFile,
) -> Result<PublishedAttachment, PublishError> {
    // Serialization is provided by BEGIN IMMEDIATE in publish().
    if !actor.can_contribute(tx).await? { return Err(PublishError::Forbidden); }
    let actor_id = actor.user_id;
    let current = resolve_target(tx, target, actor_id, file_name).await?;
    check_expected(tx, current.as_ref(), expected).await?;
    let id = match &current {
        Some(attachment) => attachment.id,
        None => match target {
            Target::Page(page_id) => sqlx::query_scalar::<_, i64>(
                "INSERT INTO attachments(owner_page_id, file_name) VALUES (?, ?) RETURNING id",
            ).bind(page_id).bind(file_name).fetch_one(&mut **tx).await?,
            Target::Detached(_) => return Err(PublishError::Conflict),
        },
    };

    // Updating the active key first frees the old key for insertion in trash.
    // Nothing is visible outside the transaction until both steps commit.
    let affected = sqlx::query(
        "UPDATE attachments SET active_storage_key=?, active_media_type=?,
         active_size_bytes=?, active_uploaded_at=CURRENT_TIMESTAMP, active_uploaded_by=? WHERE id=?",
    ).bind(&prepared.key).bind(prepared.media_type).bind(prepared.size).bind(actor_id).bind(id)
        .execute(&mut **tx).await?.rows_affected();
    if affected != 1 {
        return Err(PublishError::InconsistentMetadata);
    }

    let replaced = if let Some(old) = &current {
        record_discarded(tx, old, actor_id).await?
    } else {
        false
    };

    let action = if replaced { "Sostituito" } else { "Aggiunto" };
    let comment = format!("{action} allegato: {file_name}");
    if let Target::Page(page_id) = target {
        revision_store::record_attachment_change(tx, page_id, actor_id, &comment).await?;
    }

    Ok(PublishedAttachment { id, file_name: file_name.into(), replaced, storage_key: prepared.key.clone() })
}

async fn discard_new(storage: &MediaStorage, key: &str) {
    let storage = storage.clone();
    let key = key.to_owned();
    match tokio::task::spawn_blocking(move || storage.discard_unpublished(&key)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("Impossibile rimuovere un nuovo file non pubblicato: {error}"),
        Err(error) => eprintln!("Pulizia del nuovo file interrotta: {error}"),
    }
}

/// Validate, durably write a unique new blob, then publish its metadata.
/// The old blob is never modified; an overwrite moves its metadata to trash.
/// File-system and SQLite transactions are separate. If the task is cancelled,
/// the process crashes, or commit/rollback is uncertain, an orphan may remain;
/// it is intentionally not removed automatically until a safe offline audit.
async fn publish_target(
    database: &SqlitePool,
    storage: &MediaStorage,
    target: Target,
    actor: &SessionActor,
    file_name: &str,
    expected: ExpectedAttachment,
    data: Vec<u8>,
) -> Result<PublishedAttachment, PublishError> {
    if media_storage::media_type(file_name).is_none() {
        return Err(PublishError::InvalidName);
    }
    if data.is_empty() || data.len() as u64 > storage.max_upload_bytes() {
        return Err(PublishError::UploadSize);
    }

    // Reject unauthorized and already-stale requests before expensive work.
    {
        let mut tx = database.begin().await?;
        if !actor.can_contribute(&mut tx).await? { return Err(PublishError::Forbidden); }
        let current = resolve_target(&mut tx, target, actor.user_id, file_name).await?;
        check_expected(&mut tx, current.as_ref(), &expected).await?;
        tx.commit().await?;
    }

    let permit = VALIDATION_SLOTS.acquire().await.expect("validation semaphore is never closed");
    let worker_storage = storage.clone();
    let name = file_name.to_owned();
    let prepared = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let media_type = validate_image(&name, &data)?;
        let size = data.len() as i64; // already bounded by the upload limit
        let key = worker_storage.store(&data).map_err(PublishError::Storage)?;
        Ok::<_, PublishError>(PreparedFile { key, media_type, size })
    }).await.map_err(PublishError::Worker)??;

    let mut tx = match database.begin_with("BEGIN IMMEDIATE").await {
        Ok(tx) => tx,
        Err(error) => {
            // No metadata write has been attempted by this operation.
            discard_new(storage, &prepared.key).await;
            return Err(PublishError::Database(error));
        }
    };

    match write_metadata(&mut tx, target, actor, file_name, &expected, &prepared).await {
        Ok(result) => {
            // On COMMIT error the outcome may be unknown. Never unlink the blob.
            tx.commit().await.map_err(PublishError::CommitUncertain)?;
            Ok(result)
        }
        Err(error) => {
            // Remove the staged blob only after a confirmed rollback.
            match tx.rollback().await {
                Ok(()) => discard_new(storage, &prepared.key).await,
                Err(rollback) => eprintln!("Rollback allegato incerto, conservato il nuovo file: {rollback}"),
            }
            Err(error)
        }
    }
}

pub async fn publish(
    database: &SqlitePool, storage: &MediaStorage, page_id: i64, actor: &SessionActor,
    file_name: &str, expected: ExpectedAttachment, data: Vec<u8>,
) -> Result<PublishedAttachment, PublishError> {
    publish_target(database, storage, Target::Page(page_id), actor, file_name, expected, data).await
}

pub async fn archive_publish(
    database: &SqlitePool, storage: &MediaStorage, id: i64, actor: &SessionActor,
    file_name: &str, confirmation: ReplacementConfirmation, data: Vec<u8>,
) -> Result<PublishedAttachment, PublishError> {
    // No implicit creation nor unconfirmed upload in the archive.
    publish_target(database, storage, Target::Detached(id), actor, file_name,
        ExpectedAttachment::Confirmed(confirmation), data).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moderation::{seed_test_sessions, test_actor};
    use crate::{app_state::AppState, media_storage::TestDirectory, routes::media};
    use axum::{body::to_bytes, extract::{Path, State}, http::StatusCode, Extension};
    use image::{DynamicImage, Frame, Rgb, RgbImage, Rgba, RgbaImage, codecs::gif::GifEncoder};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::{fs, sync::Arc, time::Duration};

    const ANIMATED_WEBP: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x84, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50,
        0x56, 0x50, 0x38, 0x58, 0x0a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x41, 0x4e, 0x49, 0x4d, 0x06, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x41, 0x4e, 0x4d, 0x46,
        0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x64, 0x00, 0x00, 0x02, 0x56, 0x50, 0x38, 0x4c,
        0x0f, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x00, 0x07, 0x10, 0xfd,
        0x8f, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00, 0x41, 0x4e, 0x4d, 0x46,
        0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x4c,
        0x0f, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x00, 0x07, 0x10, 0xd1,
        0xff, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00,
    ];

    const ANIMATED_PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
        0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02,
        0x08, 0x06, 0x00, 0x00, 0x00, 0x72, 0xb6, 0x0d, 0x24, 0x00, 0x00, 0x00,
        0x08, 0x61, 0x63, 0x54, 0x4c, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0xf3, 0x8d, 0x93, 0x70, 0x00, 0x00, 0x00, 0x1a, 0x66, 0x63, 0x54,
        0x4c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x0a, 0x00, 0x00, 0xe8, 0x54, 0xdc, 0x00, 0x00, 0x00, 0x00, 0x14, 0x49,
        0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xfc, 0xcf, 0xc0, 0xf0, 0x9f, 0x81,
        0x81, 0x81, 0x81, 0x89, 0x01, 0x0a, 0x00, 0x1f, 0x17, 0x02, 0x02, 0x4f,
        0x94, 0xce, 0xbe, 0x00, 0x00, 0x00, 0x1a, 0x66, 0x63, 0x54, 0x4c, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x0a, 0x00,
        0x00, 0x73, 0x27, 0x36, 0xd4, 0x00, 0x00, 0x00, 0x18, 0x66, 0x64, 0x41,
        0x54, 0x00, 0x00, 0x00, 0x02, 0x78, 0x9c, 0x63, 0x64, 0x60, 0xf8, 0xff,
        0x9f, 0x81, 0x81, 0x81, 0x81, 0x89, 0x01, 0x0a, 0x00, 0x1d, 0x19, 0x02,
        0x02, 0xe9, 0xe6, 0xee, 0x31, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
        0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn encoded(format: ImageFormat, width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb(color)));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    fn png(color: u8) -> Vec<u8> {
        encoded(ImageFormat::Png, 1, 1, [color, 12, 31])
    }

    fn animation(frame_count: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            for i in 0..frame_count {
                let frame = Frame::new(RgbaImage::from_pixel(1, 1, Rgba([i as u8, 20, 30, 255])));
                encoder.encode_frame(frame).unwrap();
            }
        }
        bytes
    }

    #[test]
    fn supported_formats_are_decoded_not_just_identified() {
        for (format, name, mime) in [
            (ImageFormat::Png, "x.PNG", "image/png"),
            (ImageFormat::Jpeg, "x.jpeg", "image/jpeg"),
            (ImageFormat::Gif, "x.gif", "image/gif"),
            (ImageFormat::WebP, "x.webp", "image/webp"),
        ] {
            let data = encoded(format, 2, 2, [1, 2, 3]);
            assert_eq!(validate_image(name, &data).unwrap(), mime);
            assert!(validate_image(name, &data[..data.len() / 2]).is_err());
            let mut appended = data.clone();
            appended.extend_from_slice(b"trailing payload");
            assert!(validate_image(name, &appended).is_err());
        }
        assert!(validate_image("x.jpg", &png(1)).is_err());
        assert!(matches!(validate_image("x.svg", &png(1)), Err(PublishError::InvalidName)));
        // Correct signature and terminator, but no actual PNG image to decode.
        assert!(validate_image("x.png", b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xae\x42\x60\x82").is_err());
        assert!(validate_image("x.gif", b"GIF89a;").is_err());
    }

    #[test]
    fn dimensions_and_animated_gif_work_are_bounded() {
        assert!(matches!(pixels(MAX_SIDE + 1, 1), Err(PublishError::ImageLimits)));
        assert!(matches!(pixels(MAX_SIDE, MAX_SIDE), Err(PublishError::ImageLimits)));
        assert!(matches!(
            validate_image("wide.png", &encoded(ImageFormat::Png, MAX_SIDE + 1, 1, [1, 2, 3])),
            Err(PublishError::ImageLimits)
        ));
        assert_eq!(validate_image("animation.gif", &animation(2)).unwrap(), "image/gif");
        assert_eq!(validate_image("animation.webp", ANIMATED_WEBP).unwrap(), "image/webp");
        assert!(matches!(validate_image("animation.png", ANIMATED_PNG), Err(PublishError::InvalidImage)));
        assert!(matches!(
            validate_image("animation.gif", &animation(MAX_FRAMES + 1)),
            Err(PublishError::ImageLimits)
        ));
    }

    async fn fixture(temp: &TestDirectory) -> (SqlitePool, MediaStorage) {
        // Real disposable SQLite file with several connections, so concurrent
        // tests exercise database locking, not just a single in-memory connection.
        let options = SqliteConnectOptions::new()
            .filename(temp.0.join("wiki.db"))
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let db = SqlitePoolOptions::new().max_connections(4).connect_with(options).await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id,nickname,email,role) VALUES
             (1,'user','user@example.invalid','user'),
             (2,'staff','staff@example.invalid','staff'),
             (3,'admin','admin@example.invalid','admin')",
        ).execute(&db).await.unwrap();
        seed_test_sessions(&db).await;
        sqlx::query(
            "INSERT INTO pages (id,path,title,markdown,is_protected) VALUES
             (1,'Owner','Owner','',0), (2,'Protected','Protected','',1),
             (3,'Other','Other','',0)",
        ).execute(&db).await.unwrap();
        (db, temp.storage(1024 * 1024))
    }

    fn expected(result: &PublishedAttachment) -> ExpectedAttachment {
        ExpectedAttachment::Replace {
            attachment_id: result.id, active_storage_key: result.storage_key.clone(),
        }
    }

    async fn active(db: &SqlitePool, id: i64) -> Attachment {
        sqlx::query_as::<_, Attachment>("SELECT * FROM attachments WHERE id=?")
            .bind(id).fetch_one(db).await.unwrap()
    }

    async fn trash(db: &SqlitePool, id: i64) -> Vec<crate::attachments::TrashedAttachment> {
        sqlx::query_as("SELECT * FROM attachment_trash WHERE attachment_id=? ORDER BY id")
            .bind(id).fetch_all(db).await.unwrap()
    }

    fn blob_count(temp: &TestDirectory) -> usize {
        fs::read_dir(temp.0.join("media")).unwrap().count()
    }

    async fn public_bytes(db: &SqlitePool, storage: &MediaStorage, id: i64, name: &str) -> Vec<u8> {
        let state = Arc::new(AppState { database: db.clone(), tera: tera::Tera::default() });
        let response = media::serve(State(state), Extension(storage.clone()), Path((id, name.into()))).await;
        assert_eq!(response.status(), StatusCode::OK);
        to_bytes(response.into_body(), 1024 * 1024).await.unwrap().to_vec()
    }

    #[tokio::test]
    async fn validates_permissions_and_size_before_storing() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let data = png(3);
        assert!(matches!(publish(&db, &storage, 2, &test_actor(1), "x.png", ExpectedAttachment::Empty, data.clone()).await,
            Err(PublishError::Forbidden)));
        assert!(matches!(publish(&db, &storage, 1, &test_actor(999), "x.png", ExpectedAttachment::Empty, data.clone()).await,
            Err(PublishError::Forbidden)));
        assert!(matches!(publish(&db, &storage, 999, &test_actor(1), "x.png", ExpectedAttachment::Empty, data.clone()).await,
            Err(PublishError::PageNotFound)));
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "../x.png", ExpectedAttachment::Empty, data.clone()).await,
            Err(PublishError::InvalidName)));
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, vec![0; 1024 * 1024 + 1]).await,
            Err(PublishError::UploadSize)));
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, Vec::new()).await,
            Err(PublishError::UploadSize)));
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, b"not an image".to_vec()).await,
            Err(PublishError::InvalidImage)));
        assert_eq!(blob_count(&temp), 0);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attachments").fetch_one(&db).await.unwrap();
        assert_eq!(count, 0);
        let staff = publish(&db, &storage, 2, &test_actor(2), "x.png", ExpectedAttachment::Empty, data.clone()).await.unwrap();
        let admin = publish(&db, &storage, 2, &test_actor(3), "other.png", ExpectedAttachment::Empty, data).await.unwrap();
        assert_eq!(active(&db, staff.id).await.active_uploaded_by, Some(2));
        assert_eq!(active(&db, admin.id).await.active_uploaded_by, Some(3));
        db.close().await;
    }

    #[tokio::test]
    async fn confirmed_replacement_requires_current_usage_and_active_blob() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let first = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, png(1)).await.unwrap();
        assert!(matches!(replacement_preview(&db, 1, 1, "x.png", "session-a").await,
            Err(PublishError::ReferenceIndexIncomplete)));
        sqlx::query("UPDATE pages SET render_version=?,html='',toc_html=''")
            .bind(RENDER_VERSION).execute(&db).await.unwrap();
        let preview = replacement_preview(&db, 1, 1, "x.png", "session-a").await.unwrap();
        assert!(preview.used_by.is_empty());
        let confirmed = |token: &str, scope: &str| ExpectedAttachment::Confirmed(ReplacementConfirmation {
            token: token.to_owned(), session_scope: scope.to_owned(),
        });
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "x.png",
            confirmed(&preview.token, "session-b"), png(2)).await, Err(PublishError::Conflict)));

        // A newly referring guide must force a fresh confirmation.
        sqlx::query("INSERT INTO attachment_references(page_id,attachment_id,file_name) VALUES(3,?,'x.png')")
            .bind(first.id).execute(&db).await.unwrap();
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "x.png",
            confirmed(&preview.token, "session-a"), png(2)).await, Err(PublishError::Conflict)));
        let current = replacement_preview(&db, 1, 1, "x.png", "session-a").await.unwrap();
        assert_ne!(current.token, preview.token);
        assert_eq!(current.used_by, vec![(3, "Other".to_string())]);

        // Verify the guard in the metadata write transaction itself, not just
        // the cheap precheck. Model a change during decoding/staging.
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        sqlx::query("DELETE FROM attachment_references WHERE page_id=3").execute(&mut *tx).await.unwrap();
        let prepared = PreparedFile { key: "f".repeat(64), media_type: "image/png", size: 100 };
        assert!(matches!(write_metadata(&mut tx, Target::Page(1), &test_actor(1), "x.png",
            &confirmed(&current.token, "session-a"), &prepared).await, Err(PublishError::Conflict)));
        tx.rollback().await.unwrap();

        assert!(trash(&db, first.id).await.is_empty());
        assert_eq!(blob_count(&temp), 1);
        let second = publish(&db, &storage, 1, &test_actor(1), "x.png",
            confirmed(&current.token, "session-a"), png(2)).await.unwrap();
        assert_eq!(second.id, first.id);
        assert!(second.replaced);
        assert_eq!(public_bytes(&db, &storage, second.id, "x.png").await, png(2));
        assert_eq!(trash(&db, first.id).await[0].storage_key, first.storage_key);
        assert_eq!(blob_count(&temp), 2);
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "x.png",
            confirmed(&current.token, "session-a"), png(3)).await, Err(PublishError::Conflict)));
        assert_eq!(blob_count(&temp), 2);
        db.close().await;
    }

    #[tokio::test]
    async fn publication_records_snapshot_without_invalidating_editor_or_cache() {
        use crate::edit_locks;

        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        sqlx::query(
            "UPDATE pages SET markdown='Test', html='<p>Test</p>', toc_html='',
             render_version=1, forum_topic_id=123, updated_at='2000-01-01 00:00:00'
             WHERE id=1",
        ).execute(&db).await.unwrap();
        sqlx::query("INSERT INTO page_ubuntu_releases VALUES(1,'24.04')")
            .execute(&db).await.unwrap();
        let mut tx = db.begin().await.unwrap();
        revision_store::append_revision(&mut tx, 1, 1, Some("Modifica testo")).await.unwrap();
        tx.commit().await.unwrap();

        let mut conn = db.acquire().await.unwrap();
        let lease = edit_locks::acquire(&mut conn, 1, 1, 1).await.unwrap().unwrap();
        drop(conn);

        let first = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, png(1)).await.unwrap();
        let snapshot: (String, String, String, i64, i64, i64, String, String) = sqlx::query_as(
            "SELECT r.title, r.markdown, r.revision_kind, r.author_id, r.forum_topic_id,
                    r.revision_number, r.comment, v.version
             FROM page_revisions r JOIN page_revision_ubuntu_releases v ON v.revision_id=r.id
             WHERE r.page_id=1 AND r.revision_number=2",
        ).fetch_one(&db).await.unwrap();
        assert_eq!(
            (snapshot.0.as_str(), snapshot.1.as_str(), snapshot.2.as_str(), snapshot.3,
             snapshot.4, snapshot.5, snapshot.6.as_str(), snapshot.7.as_str()),
            ("Owner", "Test", "attachment", 1, 123, 2, "Aggiunto allegato: x.png", "24.04"),
        );
        let cached: (String, String, String, i64, String) = sqlx::query_as(
            "SELECT markdown,html,toc_html,render_version,updated_at FROM pages WHERE id=1",
        ).fetch_one(&db).await.unwrap();
        assert_eq!((&cached.0[..], &cached.1[..], &cached.2[..], cached.3), ("Test", "<p>Test</p>", "", 1));
        assert!(cached.4.as_str() > "2000-01-01 00:00:00");
        let timestamp: String = sqlx::query_scalar(
            "SELECT created_at FROM page_revisions WHERE page_id=1 AND revision_number=2",
        ).fetch_one(&db).await.unwrap();
        assert_eq!(timestamp, cached.4);

        publish(&db, &storage, 1, &test_actor(2), "x.png", expected(&first), png(2)).await.unwrap();
        let comment: String = sqlx::query_scalar(
            "SELECT comment FROM page_revisions WHERE page_id=1 AND revision_number=3",
        ).fetch_one(&db).await.unwrap();
        assert_eq!(comment, "Sostituito allegato: x.png");

        let mut conn = db.acquire().await.unwrap();
        assert_eq!(revision_store::recent_comments(&mut conn, 1).await.unwrap(), vec!["Modifica testo".to_owned()]);
        assert!(edit_locks::renew(&mut conn, 1, 1, &lease.token).await.unwrap().is_some());
        assert!(edit_locks::acquire(&mut conn, 1, 2, 3).await.unwrap().is_none());
        drop(conn);

        let mut tx = db.begin().await.unwrap();
        assert_eq!(edit_locks::consume_for_save(&mut tx, 1, 1, &lease.token, 1, "Owner").await.unwrap(), Some(1));
        let prepared = crate::render_cache::PreparedRender::new("Updated").unwrap();
        assert!(revision_store::update_snapshot(&mut tx, revision_store::SnapshotUpdate {
            page_id: 1,
            title: None,
            markdown: prepared.markdown(),
            prepared: Some(&prepared),
            metadata: None,
            author_id: 1,
            comment: None,
        }).await.unwrap());
        tx.commit().await.unwrap();

        let mut conn = db.acquire().await.unwrap();
        assert!(edit_locks::acquire(&mut conn, 1, 1, 2).await.unwrap().is_none());
        assert!(edit_locks::acquire(&mut conn, 1, 1, 4).await.unwrap().is_some());
        drop(conn);
        db.close().await;
    }

    #[tokio::test]
    async fn failed_revision_write_rolls_back_publication() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        sqlx::query(
            "CREATE TRIGGER test_fail_attachment_revision BEFORE INSERT ON page_revisions
             BEGIN SELECT RAISE(ABORT, 'test failure'); END",
        ).execute(&db).await.unwrap();
        sqlx::query("UPDATE pages SET updated_at='2000-01-01 00:00:00' WHERE id=1")
            .execute(&db).await.unwrap();
        let original: String = sqlx::query_scalar("SELECT updated_at FROM pages WHERE id=1")
            .fetch_one(&db).await.unwrap();
        let result = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, png(1)).await;
        assert!(matches!(result, Err(PublishError::Database(_))));
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attachments")
            .fetch_one(&db).await.unwrap();
        assert_eq!(count, 0);
        let revisions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_revisions")
            .fetch_one(&db).await.unwrap();
        assert_eq!(revisions, 0);
        let after: String = sqlx::query_scalar("SELECT updated_at FROM pages WHERE id=1")
            .fetch_one(&db).await.unwrap();
        assert_eq!(after, original);
        assert_eq!(blob_count(&temp), 0);
        db.close().await;
    }

    #[tokio::test]
    async fn replacement_preserves_identity_old_bytes_metadata_and_references() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let old_data = png(10);
        let new_data = png(50);
        let first = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, old_data.clone()).await.unwrap();
        assert!(!first.replaced);
        let original = active(&db, first.id).await;
        sqlx::query("INSERT INTO attachment_references VALUES(3,?,'x.png')")
            .bind(first.id).execute(&db).await.unwrap();
        assert_eq!(public_bytes(&db, &storage, first.id, "x.png").await, old_data);
        assert!(matches!(publish(&db, &storage, 1, &test_actor(2), "x.png", ExpectedAttachment::Empty, new_data.clone()).await,
            Err(PublishError::Conflict)));
        assert!(matches!(publish(&db, &storage, 1, &test_actor(2), "x.png", expected(&first), b"bad".to_vec()).await,
            Err(PublishError::InvalidImage)));
        assert_eq!(blob_count(&temp), 1);

        let second = publish(&db, &storage, 1, &test_actor(2), "x.png", expected(&first), new_data.clone()).await.unwrap();
        assert!(second.replaced);
        assert_eq!(first.id, second.id);
        assert_ne!(first.storage_key, second.storage_key);
        assert_eq!(public_bytes(&db, &storage, first.id, "x.png").await, new_data);
        let discarded = trash(&db, first.id).await;
        assert_eq!(discarded.len(), 1);
        assert_eq!(discarded[0].storage_key, first.storage_key);
        assert_eq!(discarded[0].media_type, original.active_media_type.unwrap());
        assert_eq!(discarded[0].size_bytes, original.active_size_bytes.unwrap());
        assert_eq!(discarded[0].uploaded_at, original.active_uploaded_at.unwrap());
        assert_eq!(discarded[0].uploaded_by, Some(1));
        assert_eq!(discarded[0].trashed_by, Some(2));
        assert_eq!(storage.read(&first.storage_key, old_data.len() as i64).unwrap(), old_data);
        assert_eq!(active(&db, first.id).await.active_uploaded_by, Some(2));
        assert_eq!(blob_count(&temp), 2);
        let refs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attachment_references WHERE attachment_id=?")
            .bind(first.id).fetch_one(&db).await.unwrap();
        assert_eq!(refs, 1);
        assert!(matches!(publish(&db, &storage, 1, &test_actor(1), "x.png", expected(&first), png(80)).await,
            Err(PublishError::Conflict)));
        assert_eq!(blob_count(&temp), 2);
        db.close().await;
    }

    #[tokio::test]
    async fn existing_inactive_identity_is_reused_and_other_pages_are_independent() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let inactive_id: i64 = sqlx::query_scalar(
            "INSERT INTO attachments(owner_page_id,file_name) VALUES(1,'x.png') RETURNING id",
        ).fetch_one(&db).await.unwrap();
        let previous = storage.store(&png(4)).unwrap();
        sqlx::query(
            "INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at)
             VALUES(?,?,'image/png',?,CURRENT_TIMESTAMP)",
        ).bind(inactive_id).bind(&previous).bind(png(4).len() as i64).execute(&db).await.unwrap();
        let active = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, png(5)).await.unwrap();
        let other = publish(&db, &storage, 3, &test_actor(1), "x.png", ExpectedAttachment::Empty, png(9)).await.unwrap();
        assert_eq!(active.id, inactive_id);
        assert!(!active.replaced);
        assert_ne!(other.id, inactive_id);
        assert_eq!(trash(&db, active.id).await.len(), 1);
        assert_eq!(trash(&db, active.id).await[0].storage_key, previous);
        assert_eq!(blob_count(&temp), 3);
        db.close().await;
    }

    #[tokio::test]
    async fn failed_database_write_rolls_back_replacement_and_removes_new_blob() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let original_data = png(1);
        let first = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, original_data.clone()).await.unwrap();
        sqlx::query(
            "CREATE TRIGGER test_fail_trash BEFORE INSERT ON attachment_trash
             BEGIN SELECT RAISE(ABORT, 'test failure'); END",
        ).execute(&db).await.unwrap();
        let result = publish(&db, &storage, 1, &test_actor(2), "x.png", expected(&first), png(2)).await;
        assert!(matches!(result, Err(PublishError::Database(_))));
        assert_eq!(active(&db, first.id).await.active_storage_key, Some(first.storage_key));
        assert!(trash(&db, first.id).await.is_empty());
        assert_eq!(blob_count(&temp), 1);
        assert_eq!(public_bytes(&db, &storage, first.id, "x.png").await, original_data);
        db.close().await;
    }

    #[tokio::test]
    async fn concurrent_confirmations_only_publish_once() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let first = publish(&db, &storage, 1, &test_actor(1), "x.png", ExpectedAttachment::Empty, png(1)).await.unwrap();
        let actor1 = test_actor(1);
        let actor2 = test_actor(2);
        let (left, right) = tokio::join!(
            publish(&db, &storage, 1, &actor1, "x.png", expected(&first), png(2)),
            publish(&db, &storage, 1, &actor2, "x.png", expected(&first), png(3)),
        );
        let winner = match (left, right) {
            (Ok(winner), Err(PublishError::Conflict)) | (Err(PublishError::Conflict), Ok(winner)) => winner,
            results => panic!("expected exactly one publication and one stale confirmation: {results:?}"),
        };
        assert_eq!(winner.id, first.id);
        assert_eq!(active(&db, first.id).await.active_storage_key, Some(winner.storage_key));
        assert_eq!(trash(&db, first.id).await.len(), 1);
        assert_eq!(blob_count(&temp), 2);
        db.close().await;
    }

    #[tokio::test]
    async fn revoked_session_cannot_publish_after_new_login() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let actor = test_actor(1);
        let mut connection = db.acquire().await.unwrap();
        assert!(actor.can_contribute(&mut connection).await.unwrap());
        drop(connection);

        // A legitimate request passed the initial check and prepared a blob.
        let data = png(1);
        let prepared = PreparedFile { key: storage.store(&data).unwrap(), size: data.len() as i64, media_type: "image/png" };
        // Its session was revoked, then the account was reinstated and logged
        // in again. Account/role checks alone would now incorrectly pass.
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        sqlx::query("UPDATE users SET moderation_state='blocked' WHERE id=1").execute(&mut *tx).await.unwrap();
        sqlx::query("DELETE FROM user_sessions WHERE user_id=1").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        sqlx::query("UPDATE users SET moderation_state='active' WHERE id=1").execute(&db).await.unwrap();
        sqlx::query("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(1,'new-session',datetime('now','+1 day'))")
            .execute(&db).await.unwrap();
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        assert!(matches!(
            write_metadata(&mut tx, Target::Page(1), &actor, "denied.png", &ExpectedAttachment::Empty, &prepared).await,
            Err(PublishError::Forbidden)
        ));
        tx.rollback().await.unwrap();
        discard_new(&storage, &prepared.key).await;
        assert_eq!(blob_count(&temp), 0);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attachments").fetch_one(&db).await.unwrap();
        assert_eq!(count, 0);
        let new_actor = SessionActor::new(1, "new-session".into());
        publish(&db, &storage, 1, &new_actor, "allowed.png", ExpectedAttachment::Empty, data).await.unwrap();
        db.close().await;
    }

    #[tokio::test]
    async fn rechecks_permissions_in_write_transaction() {
        let temp = TestDirectory::new();
        let (db, storage) = fixture(&temp).await;
        let mut connection = db.acquire().await.unwrap();
        check_permission(&mut connection, 1, 1).await.unwrap();
        drop(connection);
        // The page becomes protected while the user is preparing the image.
        sqlx::query("UPDATE pages SET is_protected=1 WHERE id=1").execute(&db).await.unwrap();
        let data = png(1);
        let prepared = PreparedFile { key: storage.store(&data).unwrap(), size: data.len() as i64, media_type: "image/png" };
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        assert!(matches!(
            write_metadata(&mut tx, Target::Page(1), &test_actor(1), "x.png", &ExpectedAttachment::Empty, &prepared).await,
            Err(PublishError::Forbidden)
        ));
        tx.rollback().await.unwrap();
        discard_new(&storage, &prepared.key).await;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attachments").fetch_one(&db).await.unwrap();
        assert_eq!(count, 0);
        assert_eq!(blob_count(&temp), 0);
        db.close().await;
    }
}
