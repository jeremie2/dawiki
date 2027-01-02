//! Page attachments: public list and authenticated, bounded upload and replacement.
//! The editor shares these routes via the explicit JSON format.
//! An overwrite requires a fresh confirmation of the active file and its usage.
use std::{collections::{HashMap, HashSet}, sync::Arc, time::Duration};

use axum::{
    extract::{Multipart, Path, Query, State, multipart::MultipartError},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Extension, Form, Json,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::{
    app_state::AppState,
    attachment_publication::{self, ExpectedAttachment, PublishError, ReplacementConfirmation},
    attachment_trash::{self, TrashAction, TrashConfirmation},
    attachments,
    error::AppError,
    media_storage::{self, MediaStorage},
    page_path::normalize_page_path,
    render_cache::RENDER_VERSION,
};

use super::{
    auth::{attachment_confirmation_scope, attachment_form_token, archive_form_token, archive_scope, current_user, current_user_on, session_actor, CurrentUser},
    pages::{can_edit_protected, can_edit_restricted, can_read_hidden, insert_navigation_context, page_view_context, render_template, AppResult},
};

// Bound the number of bodies buffered by this route, separately from the
// publication service's decoder semaphore. Refuse rather than queue uploads.
static UPLOAD_SLOTS: Semaphore = Semaphore::const_new(2);
const FORM_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(sqlx::FromRow)]
struct OwnerPage {
    id: i64,
    title: String,
    is_protected: i64,
    is_hidden: bool,
    write_restricted: i64,
    trashed_at: Option<String>,
    trash_reason: Option<String>,
}

#[derive(Serialize)]
struct AttachmentItem {
    id: i64,
    file_name: String,
    url: String,
    size_label: String,
    uploaded_at: String,
    used_by: Vec<UsagePage>,
}

#[derive(Serialize)]
struct ReferencedItem {
    id: i64,
    file_name: String,
    url: String,
    active: bool,
    owner_path: Option<String>,
    management_url: Option<String>,
    detached_from_path: Option<String>,
}

/// Categorize the current page's verified references. Public views reveal
/// neither foreign trash metadata nor physical keys. Unknown targets are
/// reported as missing, not silently attributed to an ID with a different name.
fn referenced_items(
    rows: Vec<attachments::ReferencedAttachment>,
    page_id: i64,
    can_manage_archive: bool,
) -> (Vec<ReferencedItem>, Vec<ReferencedItem>, Vec<ReferencedItem>) {
    let (mut foreign, mut detached, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for row in rows {
        let active = row.active && media_storage::media_type(&row.file_name).is_some();
        let resolved = row.matched_id.is_some();
        if resolved && row.owner_page_id == Some(page_id) && active {
            continue; // already listed among the owner's active attachments
        }
        let management_url = if let Some(path) = row.owner_path.as_deref() {
            if active {
                Some(format!("{}#allegato-{}", service_url(path), row.attachment_id))
            } else {
                Some(service_url(path))
            }
        } else if resolved && row.owner_page_id.is_none() && can_manage_archive {
            Some(format!("/~archivio-allegati#allegato-{}", row.attachment_id))
        } else {
            None
        };
        let item = ReferencedItem {
            id: row.attachment_id,
            url: if active { format!("/~media/{}/{}", row.attachment_id, row.file_name) } else { String::new() },
            file_name: row.file_name,
            active,
            owner_path: row.owner_path,
            management_url,
            detached_from_path: if can_manage_archive { row.detached_from_path } else { None },
        };
        if !resolved || row.owner_page_id == Some(page_id) {
            missing.push(item);
        } else if row.owner_page_id.is_some() {
            foreign.push(item);
        } else {
            detached.push(item);
        }
    }
    (foreign, detached, missing)
}

#[derive(Serialize)]
struct TrashItem {
    id: i64,
    file_name: String,
    preview_url: String,
    size_label: String,
    uploaded_at: String,
    trashed_at: String,
    active: bool,
    pending: bool,
}

#[derive(Serialize)]
struct UsagePage {
    path: String,
    url: String,
    this_page: bool,
}

#[derive(Serialize)]
struct Replacement {
    file_name: String,
    token: String,
    used_by: Vec<UsagePage>,
}

fn usage_page(owner_id: i64, page_id: i64, path: String) -> UsagePage {
    let mut url = url::Url::parse("http://localhost/").expect("constant URL");
    url.set_path(&format!("/{path}"));
    UsagePage { path, url: url.path().to_owned(), this_page: page_id == owner_id }
}

#[derive(Deserialize)]
pub struct AttachmentsQuery {
    uploaded: Option<u8>,
    replaced: Option<u8>,
    trashed: Option<u8>,
    restored: Option<u8>,
    purged: Option<u8>,
    format: Option<String>,
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn size_label(bytes: u64) -> String {
    if bytes >= 1024 * 1024 && bytes.is_multiple_of(1024 * 1024) {
        format!("{} MiB", bytes / (1024 * 1024))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 && bytes.is_multiple_of(1024) {
        format!("{} KiB", bytes / 1024)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn may_upload(page: &OwnerPage, user: Option<&CurrentUser>) -> bool {
    user.is_some_and(|user| user.can_contribute && can_edit_restricted(user.role, page.write_restricted))
}

// Keep non-ASCII page paths correctly encoded for the Location HTTP header.
fn encoded_service_url(service: &str, path: &str) -> String {
    let mut url = url::Url::parse("http://localhost/").expect("constant URL");
    url.set_path(&format!("/{service}/{path}"));
    url.path().to_owned()
}

fn service_url(path: &str) -> String {
    encoded_service_url("~allegati", path)
}

fn management_url(path: &str) -> String {
    encoded_service_url("~gestione-allegati", path)
}

const OWNER_SQL: &str = "
    SELECT id,title,is_protected,is_hidden,effective_write_restricted AS write_restricted,trashed_at,
           CASE WHEN is_hidden=0 OR ?2 THEN trash_reason END AS trash_reason
    FROM pages WHERE path=?1";

async fn owner_on(
    connection: &mut sqlx::SqliteConnection, path: &str, privileged: bool,
) -> Result<OwnerPage, AppError> {
    sqlx::query_as::<_, OwnerPage>(OWNER_SQL)
        .bind(path).bind(privileged).fetch_optional(connection).await?
        .ok_or_else(|| AppError::NotFound(format!("La pagina /{path} non esiste.")))
}

async fn owner(state: &AppState, path: &str) -> Result<OwnerPage, AppError> {
    let mut connection = state.database.acquire().await?;
    // Mutation callers obtain their own guarded authorization. The private
    // lifecycle reason isn't needed outside the authorized listing snapshot.
    owner_on(&mut connection, path, false).await
}

#[derive(Default)]
struct ListOptions {
    uploaded: bool,
    replaced: bool,
    json_format: bool,
    problem: Option<FormProblem>,
    replacement: Option<Replacement>,
    trash_notice: Option<TrashAction>,
}

async fn render_list(
    state: &AppState,
    storage: &MediaStorage,
    path: &str,
    headers: &HeaderMap,
    options: ListOptions,
) -> AppResult {
    let ListOptions { uploaded, replaced, json_format, problem, replacement, trash_notice } = options;
    // Session, owner visibility, files and usage share one read snapshot.
    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, headers).await?;
    let privileged = can_read_hidden(user.as_ref());
    let page = owner_on(&mut tx, path, privileged).await?;
    let restricted = page.is_hidden && !privileged;
    let can_upload = may_upload(&page, user.as_ref());
    let can_purge = if can_upload && !json_format {
        attachment_trash::staff_allowed(&mut tx,
            user.as_ref().expect("management requires user").id).await?
    } else { false };
    let files = attachments::list_owned(&mut tx, page.id).await?;
    let reference_index_complete = attachments::reference_index_complete(&mut tx, RENDER_VERSION).await?;
    let mut usage: HashMap<i64, Vec<UsagePage>> = HashMap::new();
    for (attachment_id, page_id, using_path) in
        attachments::verified_owned_usage(&mut tx, page.id, RENDER_VERSION).await?
    {
        usage.entry(attachment_id).or_default().push(usage_page(page.id, page_id, using_path));
    }
    // Keep the editor's owned-only JSON contract unchanged. The reverse
    // inventory belongs to the HTML attachments page.
    let can_manage_archive = if !json_format && user.as_ref().is_some_and(|u| can_edit_protected(u.role)) {
        attachment_trash::staff_allowed(&mut tx, user.as_ref().expect("staff user").id).await?
    } else { false };
    let (foreign_items, detached_items, missing_items) = if json_format {
        (Vec::new(), Vec::new(), Vec::new())
    } else {
        let mut rows = attachments::referenced_attachments(&mut tx, page.id, RENDER_VERSION).await?;
        if restricted {
            // Active attachments are public even if their owner is hidden.
            // Missing/inactive reference names may be arbitrary Markdown text.
            rows.retain(|row| row.active && row.matched_id.is_some() && media_storage::media_type(&row.file_name).is_some());
        }
        referenced_items(rows, page.id, can_manage_archive)
    };
    // Only users who may edit the owner see trash metadata/preview IDs.
    // The editor's JSON continues to contain active attachments only.
    let trash_items = if can_upload && !json_format {
        let names = files.iter().map(|file| (file.id, file)).collect::<HashMap<_, _>>();
        attachments::list_trash(&mut tx, page.id).await?.into_iter().filter_map(|file| {
            let pending = file.purge_pending == 1;
            if pending && !can_purge { return None; }
            let owner = names.get(&file.attachment_id)?;
            media_storage::media_type(&owner.file_name)?;
            let size = u64::try_from(file.size_bytes).ok()?;
            Some(TrashItem {
                id: file.id,
                file_name: owner.file_name.clone(),
                preview_url: if pending { String::new() } else { format!("/~media-cestino/{}", file.id) },
                size_label: size_label(size),
                uploaded_at: file.uploaded_at,
                trashed_at: file.trashed_at,
                active: owner.active_storage_key.is_some(),
                pending,
            })
        }).collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    tx.commit().await?;
    // Public items never expose inactive/trash files or physical keys.
    let items = files.into_iter().filter_map(|file| {
        if file.active_storage_key.is_none() || media_storage::media_type(&file.file_name).is_none() {
            return None;
        }
        let size = u64::try_from(file.active_size_bytes?).ok()?;
        let url = format!("/~media/{}/{}", file.id, file.file_name);
        Some(AttachmentItem {
            id: file.id,
            file_name: file.file_name,
            url,
            size_label: size_label(size),
            uploaded_at: file.active_uploaded_at?,
            used_by: usage.remove(&file.id).unwrap_or_default(),
        })
    }).collect::<Vec<_>>();

    let csrf = if can_upload {
        Some(attachment_form_token(headers, page.id)
            .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?)
    } else {
        None
    };
    if json_format {
        return Ok(no_store(Json(serde_json::json!({
            "attachments": items,
            "reference_index_complete": reference_index_complete,
            "can_upload": can_upload,
            "csrf": csrf,
            "max_upload_bytes": storage.max_upload_bytes(),
            "max_upload_label": size_label(storage.max_upload_bytes()),
        })).into_response()));
    }

    let mut context = page_view_context(path, &page.title, "", "");
    insert_navigation_context(&mut context, user.as_ref());
    context.insert("show_attachments", &true);
    context.insert("page_actions_visible", &true);
    context.insert("is_protected", &(page.is_protected != 0));
    context.insert("is_hidden", &page.is_hidden);
    context.insert("content_restricted", &restricted);
    context.insert("page_trashed_at", &page.trashed_at);
    context.insert("page_trash_reason", &page.trash_reason);
    context.insert("can_edit_page", &can_upload);
    context.insert("can_upload", &can_upload);
    context.insert("attachments_url", &service_url(path));
    context.insert("attachments", &items);
    context.insert("foreign_attachments", &foreign_items);
    context.insert("detached_attachments", &detached_items);
    context.insert("missing_attachments", &missing_items);
    context.insert("reference_index_complete", &reference_index_complete);
    context.insert("max_upload_label", &size_label(storage.max_upload_bytes()));
    context.insert("uploaded", &uploaded);
    context.insert("replaced", &replaced);
    context.insert("trashed", &(trash_notice == Some(TrashAction::Trash)));
    context.insert("restored", &(trash_notice == Some(TrashAction::Restore)));
    context.insert("purged", &(trash_notice == Some(TrashAction::Purge)));
    context.insert("can_purge", &can_purge);
    context.insert("has_pending", &trash_items.iter().any(|file| file.pending));
    if can_upload {
        context.insert("management_url", &management_url(path));
        context.insert("trash_items", &trash_items);
        if let Some(replacement) = replacement {
            context.insert("replacement", &replacement);
        }
    }
    if let Some(csrf) = csrf {
        context.insert("attachment_csrf", &csrf);
    }
    if let Some((_, message)) = problem {
        context.insert("upload_error", &message);
    }
    let mut response = render_template(state, "page_attachments.html", context).await?;
    if let Some((status, _)) = problem {
        *response.status_mut() = status;
    }
    Ok(no_store(response))
}

#[derive(Serialize)]
struct ArchivedItem {
    id: i64,
    file_name: String,
    url: String,
    active: bool,
    size_label: Option<String>,
    origin: String,
    detached_at: String,
    used_by: Vec<UsagePage>,
}

#[derive(Serialize)]
struct ArchivedTrashItem {
    id: i64,
    attachment_id: i64,
    file_name: String,
    origin: String,
    identity_visible: bool,
    preview_url: String,
    size_label: String,
    trashed_at: String,
    pending: bool,
}

/// Unused inactive identities remain in the database, not the main list.
/// Keep broken references actionable, and never assume the absence of usage
/// when the index is incomplete.
fn archive_identity_visible(active: bool, reference_index_complete: bool, has_usage: bool) -> bool {
    active || !reference_index_complete || has_usage
}

/// Staff-only inventory of detached identities and their trash.
pub async fn archive(
    State(state): State<Arc<AppState>>,
    Query(query): Query<AttachmentsQuery>,
    headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !can_edit_protected(user.role) {
        return Ok(no_store((StatusCode::FORBIDDEN, "Archivio riservato a staff e amministratori.").into_response()));
    }
    if !attachment_trash::staff_allowed(&mut tx, user.id).await? {
        return Ok(no_store((StatusCode::FORBIDDEN, "Archivio riservato a staff e amministratori.").into_response()));
    }
    let complete = attachments::reference_index_complete(&mut tx, RENDER_VERSION).await?;
    let files = attachments::list_detached(&mut tx).await?;
    let trash = attachments::list_detached_trash(&mut tx).await?;
    let mut usage: HashMap<i64, Vec<UsagePage>> = HashMap::new();
    for (attachment_id, page_id, using_path) in attachments::verified_detached_usage(&mut tx, RENDER_VERSION).await? {
        // There is no owning page, so no reference can be "this page".
        usage.entry(attachment_id).or_default().push(usage_page(0, page_id, using_path));
    }
    tx.commit().await?;

    let metadata = files.iter().map(|file| (
        file.id, (file.file_name.clone(), file.detached_from_path.clone().unwrap_or_default()),
    )).collect::<HashMap<_, _>>();
    let items = files.into_iter().filter_map(|file| {
        let active = file.active_storage_key.is_some() && media_storage::media_type(&file.file_name).is_some();
        let used_by = usage.remove(&file.id).unwrap_or_default();
        if !archive_identity_visible(active, complete, !used_by.is_empty()) {
            return None;
        }
        Some(ArchivedItem {
            id: file.id,
            url: if active { format!("/~media/{}/{}", file.id, file.file_name) } else { String::new() },
            file_name: file.file_name,
            active,
            size_label: file.active_size_bytes.and_then(|size| u64::try_from(size).ok()).map(size_label),
            origin: file.detached_from_path.unwrap_or_default(),
            detached_at: file.detached_at.unwrap_or_default(),
            used_by,
        })
    }).collect::<Vec<_>>();
    let visible_ids = items.iter().map(|file| file.id).collect::<HashSet<_>>();
    let trash_items = trash.into_iter().filter_map(|file| {
        let (name, origin) = metadata.get(&file.attachment_id)?;
        let pending = file.purge_pending == 1;
        Some(ArchivedTrashItem {
            id: file.id,
            attachment_id: file.attachment_id,
            file_name: name.clone(),
            origin: origin.clone(),
            identity_visible: visible_ids.contains(&file.attachment_id),
            preview_url: if pending { String::new() } else { format!("/~media-cestino/{}", file.id) },
            size_label: size_label(u64::try_from(file.size_bytes).ok()?),
            trashed_at: file.trashed_at,
            pending,
        })
    }).collect::<Vec<_>>();
    let mut context = tera::Context::new();
    insert_navigation_context(&mut context, Some(&user));
    context.insert("attachments", &items);
    context.insert("trash_items", &trash_items);
    context.insert("reference_index_complete", &complete);
    context.insert("replaced", &(query.replaced == Some(1)));
    context.insert("uploaded", &(query.uploaded == Some(1)));
    context.insert("trashed", &(query.trashed == Some(1)));
    context.insert("restored", &(query.restored == Some(1)));
    context.insert("purged", &(query.purged == Some(1)));
    context.insert("has_pending", &trash_items.iter().any(|file| file.pending));
    Ok(no_store(render_template(&state, "attachment_archive.html", context).await?))
}

pub async fn show(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path(raw_path): Path<String>,
    Query(query): Query<AttachmentsQuery>,
    headers: HeaderMap,
) -> AppResult {
    let path = normalize_page_path(&raw_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    let trash_notice = if query.trashed == Some(1) { Some(TrashAction::Trash) }
        else if query.restored == Some(1) { Some(TrashAction::Restore) }
        else if query.purged == Some(1) { Some(TrashAction::Purge) } else { None };
    render_list(&state, &storage, &path, &headers, ListOptions {
        uploaded: query.uploaded == Some(1),
        replaced: query.replaced == Some(1),
        json_format: query.format.as_deref() == Some("json"),
        trash_notice,
        ..ListOptions::default()
    }).await
}

type FormProblem = (StatusCode, &'static str);

fn malformed() -> FormProblem {
    (StatusCode::BAD_REQUEST, "Richiesta di caricamento non valida. Seleziona un solo file.")
}

fn unauthorized_csrf() -> FormProblem {
    (StatusCode::FORBIDDEN, "Sessione non valida per questa pagina. Riapri la pagina Allegati.")
}

fn too_large() -> FormProblem {
    (StatusCode::PAYLOAD_TOO_LARGE, "Il file supera la dimensione massima consentita.")
}

fn multipart_problem(error: MultipartError) -> FormProblem {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        too_large()
    } else {
        malformed()
    }
}

/// Read exactly csrf, optional confirmation, then file; CSRF is checked BEFORE file bytes are
/// collected. The native HTML form sends the fields in this order.
/// Ignore the client-supplied MIME type; publication validates the actual image.
async fn read_form(
    mut multipart: Multipart,
    expected_token: &str,
    limit: usize,
) -> Result<(String, Vec<u8>, Option<String>), FormProblem> {
    {
        let mut field = multipart.next_field().await.map_err(multipart_problem)?.ok_or_else(malformed)?;
        if field.name() != Some("csrf") || field.file_name().is_some() {
            return Err(unauthorized_csrf());
        }
        let mut token = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(multipart_problem)? {
            if chunk.len() > 64 - token.len() {
                return Err(unauthorized_csrf());
            }
            token.extend_from_slice(&chunk);
        }
        if token.as_slice() != expected_token.as_bytes() {
            return Err(unauthorized_csrf());
        }
    }

    let (name, data, confirmation) = {
        let mut field = multipart.next_field().await.map_err(multipart_problem)?.ok_or_else(malformed)?;
        let confirmation = if field.name() == Some("confirmation") {
            if field.file_name().is_some() { return Err(malformed()); }
            let mut token = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(multipart_problem)? {
                if chunk.len() > 64 - token.len() { return Err(malformed()); }
                token.extend_from_slice(&chunk);
            }
            if token.len() != 64 || !token.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)) {
                return Err(malformed());
            }
            drop(field);
            field = multipart.next_field().await.map_err(multipart_problem)?.ok_or_else(malformed)?;
            Some(String::from_utf8(token).expect("ASCII token"))
        } else {
            None
        };
        if field.name() != Some("file") {
            return Err(malformed());
        }
        let name = field.file_name().ok_or_else(malformed)?.to_owned();
        if media_storage::media_type(&name).is_none() {
            return Err((StatusCode::BAD_REQUEST, "Nome o formato del file non consentito."));
        }
        let mut data = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(multipart_problem)? {
            if chunk.len() > limit - data.len() {
                return Err(too_large());
            }
            data.extend_from_slice(&chunk);
        }
        if data.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "Il file è vuoto."));
        }
        (name, data, confirmation)
    };

    // Do not publish if the request contains additional files, duplicate fields
    // or an invalid multipart ending. All parsing finishes before publication.
    if multipart.next_field().await.map_err(multipart_problem)?.is_some() {
        return Err(malformed());
    }
    Ok((name, data, confirmation))
}

fn publication_problem(error: PublishError) -> FormProblem {
    match error {
        PublishError::InvalidName => (StatusCode::BAD_REQUEST, "Nome o formato del file non consentito."),
        PublishError::InvalidImage => (StatusCode::BAD_REQUEST, "Il file non è un'immagine valida o supportata."),
        PublishError::ImageLimits => (StatusCode::BAD_REQUEST, "L'immagine supera i limiti di dimensioni o fotogrammi."),
        PublishError::UploadSize => too_large(),
        PublishError::PageNotFound => (StatusCode::NOT_FOUND, "La pagina non esiste più."),
        PublishError::Forbidden => (StatusCode::FORBIDDEN, "Non hai i permessi per caricare allegati su questa pagina."),
        PublishError::Conflict => (StatusCode::CONFLICT, "L'allegato è cambiato. Controlla l'elenco prima di riprovare."),
        PublishError::ReferenceIndexIncomplete => (StatusCode::CONFLICT, "Impossibile sostituire l'immagine: l'indice dei riferimenti non è completo. Occorre rigenerare la cache delle pagine."),
        PublishError::CommitUncertain(ref error) => {
            eprintln!("Esito pubblicazione allegato incerto: {error}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Esito del caricamento incerto. Controlla l'elenco prima di riprovare.")
        }
        other => {
            eprintln!("Errore pubblicazione allegato: {other:?}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Impossibile completare il caricamento.")
        }
    }
}

// Keep the ordinary form response and the editor's JSON response on the
// same authorization, parsing and publication path.
async fn upload_problem(
    state: &AppState,
    storage: &MediaStorage,
    path: &str,
    headers: &HeaderMap,
    json_format: bool,
    problem: FormProblem,
) -> AppResult {
    if json_format {
        let (status, message) = problem;
        return Ok(no_store((status, Json(serde_json::json!({ "message": message }))).into_response()));
    }
    render_list(state, storage, path, headers, ListOptions {
        problem: Some(problem),
        ..ListOptions::default()
    }).await
}

pub async fn upload(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path(raw_path): Path<String>,
    Query(query): Query<AttachmentsQuery>,
    headers: HeaderMap,
    multipart: Multipart,
) -> AppResult {
    let path = normalize_page_path(&raw_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    let json_format = query.format.as_deref() == Some("json");
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    let page = owner(&state, &path).await?;
    if !may_upload(&page, Some(&user)) {
        return upload_problem(&state, &storage, &path, &headers, json_format,
            (StatusCode::FORBIDDEN, "Non hai i permessi per caricare allegati su questa pagina.")).await;
    }
    let expected_token = attachment_form_token(&headers, page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;

    let Ok(_slot) = UPLOAD_SLOTS.try_acquire() else {
        return upload_problem(&state, &storage, &path, &headers, json_format,
            (StatusCode::SERVICE_UNAVAILABLE, "Ci sono altri caricamenti in corso. Riprova tra poco.")).await;
    };
    let form = tokio::time::timeout(
        FORM_TIMEOUT, read_form(multipart, &expected_token, storage.max_upload_bytes() as usize),
    ).await;
    let (name, data, confirmation) = match form {
        Ok(Ok(value)) => value,
        Ok(Err(problem)) => return upload_problem(&state, &storage, &path, &headers, json_format, problem).await,
        Err(_) => return upload_problem(&state, &storage, &path, &headers, json_format,
            (StatusCode::REQUEST_TIMEOUT, "Tempo disponibile per il caricamento scaduto.")).await,
    };

    // Resolve the session again after reading the body. The publication
    // service rechecks the exact session, contribution policy, role and
    // page protection within the write transaction.
    let Some(still_authenticated) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Sessione scaduta. Accedi nuovamente.").into_response()));
    };
    if still_authenticated.id != user.id {
        return Ok(no_store((StatusCode::FORBIDDEN, "Sessione non valida.").into_response()));
    }

    let session_scope = attachment_confirmation_scope(&headers, page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let was_confirmed = confirmation.is_some();
    let upload_size_label = size_label(data.len() as u64);
    let expected = match confirmation {
        Some(token) => ExpectedAttachment::Confirmed(ReplacementConfirmation {
            token,
            session_scope: session_scope.clone(),
        }),
        None => ExpectedAttachment::Empty,
    };
    match attachment_publication::publish(
        &state.database, &storage, page.id, &session_actor(&headers, user.id)?, &name, expected, data,
    ).await {
        Ok(published) if json_format => Ok(no_store((StatusCode::CREATED, Json(serde_json::json!({
            "url": format!("/~media/{}/{}", published.id, published.file_name),
            "file_name": published.file_name,
            "replaced": published.replaced,
            "size_label": upload_size_label,
        }))).into_response())),
        Ok(published) => {
            let notice = if published.replaced { "replaced=1" } else { "uploaded=1" };
            Ok(no_store(Redirect::to(&format!("{}?{notice}", service_url(&path))).into_response()))
        }
        Err(PublishError::Conflict) => {
            // A stale confirmation also reaches this branch. Never reuse it:
            // provide a fresh snapshot and require another deliberate action.
            match attachment_publication::replacement_preview(
                &state.database, page.id, user.id, &name, &session_scope,
            ).await {
                Ok(preview) => {
                    let replacement = Replacement {
                        file_name: name,
                        token: preview.token,
                        used_by: preview.used_by.into_iter()
                            .map(|(id, path)| usage_page(page.id, id, path)).collect(),
                    };
                    let message = if was_confirmed {
                        "La conferma non è più valida. Controlla i dati aggiornati e conferma nuovamente la sostituzione."
                    } else {
                        "Esiste già un allegato attivo con questo nome. Conferma la sostituzione dopo aver controllato gli utilizzi."
                    };
                    if json_format {
                        return Ok(no_store((StatusCode::CONFLICT, Json(serde_json::json!({
                            "code": "replacement_required",
                            "message": message,
                            "replacement": replacement,
                        }))).into_response()));
                    }
                    render_list(&state, &storage, &path, &headers, ListOptions {
                        problem: Some((StatusCode::CONFLICT, message)),
                        replacement: Some(replacement),
                        ..ListOptions::default()
                    }).await
                }
                Err(error) => upload_problem(&state, &storage, &path, &headers, json_format,
                    publication_problem(error)).await,
            }
        }
        Err(error) => {
            let problem = publication_problem(error);
            upload_problem(&state, &storage, &path, &headers, json_format, problem).await
        }
    }
}

#[derive(Deserialize)]
pub struct ManageQuery {
    action: TrashAction,
    id: i64,
}

#[derive(Deserialize)]
pub struct ManageForm {
    action: TrashAction,
    id: i64,
    csrf: String,
    confirmation: String,
}

fn trash_problem(error: PublishError) -> FormProblem {
    match error {
        PublishError::PurgeDurability => (StatusCode::CONFLICT, "L'eliminazione definitiva richiede un database SQLite persistente con journal e synchronous EXTRA (FULL è sufficiente in modalità WAL)."),
        PublishError::PurgePending => (StatusCode::SERVICE_UNAVAILABLE, "Eliminazione definitiva avviata, ma non confermata sullo storage. Controlla il cestino e, se presente, completa l'eliminazione."),
        PublishError::Forbidden => (StatusCode::FORBIDDEN, "Non hai i permessi per questa operazione."),
        PublishError::Conflict => (StatusCode::CONFLICT, "L'allegato è cambiato o non è più disponibile. Controlla l'elenco."),
        PublishError::ReferenceIndexIncomplete => (StatusCode::CONFLICT, "L'indice dei riferimenti non è completo. Occorre rigenerare la cache delle pagine."),
        PublishError::Storage(_) | PublishError::InvalidImage | PublishError::InconsistentMetadata => {
            eprintln!("Impossibile recuperare allegato dal cestino: {error:?}");
            (StatusCode::CONFLICT, "Il file non è leggibile o i suoi metadati non sono coerenti. Nessuna modifica effettuata.")
        }
        PublishError::CommitUncertain(ref error) => {
            eprintln!("Esito operazione sul cestino incerto: {error}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Esito dell'operazione incerto. Controlla l'elenco prima di riprovare.")
        }
        other => publication_problem(other),
    }
}

/// The requested management dialog, including whether the previous snapshot is stale.
struct ManagementDialog {
    action: TrashAction,
    id: i64,
    stale: bool,
}

async fn confirm_management(
    state: &AppState,
    storage: &MediaStorage,
    path: &str,
    headers: &HeaderMap,
    page: &OwnerPage,
    user: &CurrentUser,
    dialog: ManagementDialog,
) -> AppResult {
    let ManagementDialog { action, id, stale } = dialog;
    let csrf = attachment_form_token(headers, page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let scope = attachment_confirmation_scope(headers, page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let preview = match attachment_trash::preview(&state.database, page.id, user.id, action, id, &scope).await {
        Ok(preview) => preview,
        Err(error) => return upload_problem(state, storage, path, headers, false, trash_problem(error)).await,
    };
    let used_by = preview.used_by.into_iter()
        .map(|(id, path)| usage_page(page.id, id, path)).collect::<Vec<_>>();
    let image_url = match action {
        TrashAction::Trash => format!("/~media/{id}/{}", preview.file_name),
        TrashAction::Restore | TrashAction::Purge if !preview.pending => format!("/~media-cestino/{id}"),
        TrashAction::Restore | TrashAction::Purge => String::new(),
    };
    let mut context = page_view_context(path, &page.title, "", "");
    insert_navigation_context(&mut context, Some(user));
    context.insert("show_attachments", &true);
    context.insert("page_actions_visible", &true);
    context.insert("is_protected", &(page.is_protected != 0));
    context.insert("page_trashed_at", &page.trashed_at);
    context.insert("page_trash_reason", &page.trash_reason);
    context.insert("can_edit_page", &true);
    context.insert("attachments_url", &service_url(path));
    context.insert("management_url", &management_url(path));
    context.insert("attachment_csrf", &csrf);
    context.insert("confirmation", &preview.token);
    context.insert("target_id", &id);
    context.insert("action", &action.as_str());
    context.insert("is_restore", &(action == TrashAction::Restore));
    context.insert("is_purge", &(action == TrashAction::Purge));
    context.insert("pending", &preview.pending);
    let (label, question) = match action {
        TrashAction::Trash => ("Cestina", "Cestinare"),
        TrashAction::Restore => ("Ripristina", "Ripristinare"),
        TrashAction::Purge if preview.pending => ("Completa eliminazione", "Completare l'eliminazione di"),
        TrashAction::Purge => ("Elimina definitivamente", "Eliminare definitivamente"),
    };
    context.insert("action_label", &label);
    context.insert("action_question", &question);
    context.insert("active", &preview.active);
    context.insert("file_name", &preview.file_name);
    context.insert("image_url", &image_url);
    context.insert("size_label", &size_label(u64::try_from(preview.size_bytes).unwrap_or(0)));
    context.insert("used_by", &used_by);
    context.insert("stale", &stale);
    let mut response = render_template(state, "attachment_confirm.html", context).await?;
    if stale { *response.status_mut() = StatusCode::CONFLICT; }
    Ok(no_store(response))
}

pub async fn manage_show(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path(raw_path): Path<String>,
    Query(query): Query<ManageQuery>,
    headers: HeaderMap,
) -> AppResult {
    let path = normalize_page_path(&raw_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    let page = owner(&state, &path).await?;
    if !may_upload(&page, Some(&user)) ||
        (query.action == TrashAction::Purge && !can_edit_protected(user.role))
    {
        return Ok(no_store((StatusCode::FORBIDDEN, "Non hai i permessi per gestire gli allegati.").into_response()));
    }
    confirm_management(&state, &storage, &path, &headers, &page, &user, ManagementDialog {
        action: query.action,
        id: query.id,
        stale: false,
    }).await
}

pub async fn manage_apply(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ManageForm>,
) -> AppResult {
    let path = normalize_page_path(&raw_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    let page = owner(&state, &path).await?;
    if !may_upload(&page, Some(&user)) ||
        (form.action == TrashAction::Purge && !can_edit_protected(user.role)) ||
        attachment_form_token(&headers, page.id).as_deref() != Some(form.csrf.as_str())
    {
        return Ok(no_store((StatusCode::FORBIDDEN, "Permessi o sessione non validi.").into_response()));
    }
    if form.confirmation.len() != 64 || !form.confirmation.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Ok(no_store((StatusCode::BAD_REQUEST, "Conferma non valida.").into_response()));
    }
    let scope = attachment_confirmation_scope(&headers, page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    match attachment_trash::apply(&state.database, &storage, page.id, &session_actor(&headers, user.id)?,
        form.action, form.id, TrashConfirmation { scope: &scope, token: &form.confirmation }).await
    {
        Ok(()) => {
            let notice = match form.action {
                TrashAction::Trash => "trashed=1",
                TrashAction::Restore => "restored=1",
                TrashAction::Purge => "purged=1",
            };
            Ok(no_store(Redirect::to(&format!("{}?{notice}", service_url(&path))).into_response()))
        }
        Err(PublishError::Conflict) => {
            // If the target still exists, show the new snapshot and require a
            // fresh explicit submit. Otherwise return to the list with an error.
            confirm_management(&state, &storage, &path, &headers, &page, &user, ManagementDialog {
                action: form.action,
                id: form.id,
                stale: true,
            }).await
        }
        Err(error) => upload_problem(&state, &storage, &path, &headers, false, trash_problem(error)).await,
    }
}

const ARCHIVE_URL: &str = "/~archivio-allegati";
const ARCHIVE_MANAGEMENT: &str = "/~archivio-allegati/gestione";

fn archive_problem(problem: FormProblem) -> Response {
    no_store((problem.0, problem.1).into_response())
}

fn archive_forbidden() -> Response {
    archive_problem((StatusCode::FORBIDDEN, "Archivio riservato a staff e amministratori."))
}

fn archive_notice(notice: &str) -> Response {
    no_store(Redirect::to(&format!("{ARCHIVE_URL}?{notice}")).into_response())
}

pub async fn archive_manage_show(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ManageQuery>,
    headers: HeaderMap,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !user.can_contribute || !can_edit_protected(user.role) { return Ok(archive_forbidden()); }
    let scope = archive_scope(&headers).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let preview = match attachment_trash::archive_preview(&state.database, user.id, query.action, query.id, &scope).await {
        Ok(preview) => preview,
        Err(error) => return Ok(archive_problem(trash_problem(error))),
    };
    let (label, question) = match query.action {
        TrashAction::Trash => ("Cestina", "Cestinare"),
        TrashAction::Restore => ("Ripristina", "Ripristinare"),
        TrashAction::Purge if preview.pending => ("Completa eliminazione", "Completare l'eliminazione di"),
        TrashAction::Purge => ("Elimina definitivamente", "Eliminare definitivamente"),
    };
    let image_url = match query.action {
        TrashAction::Trash => format!("/~media/{}/{}", query.id, preview.file_name),
        TrashAction::Restore | TrashAction::Purge if !preview.pending => format!("/~media-cestino/{}", query.id),
        _ => String::new(),
    };
    let used_by = preview.used_by.into_iter().map(|(id, path)| usage_page(0, id, path)).collect::<Vec<_>>();
    let mut context = tera::Context::new();
    insert_navigation_context(&mut context, Some(&user));
    context.insert("title", &"Archivio allegati");
    context.insert("breadcrumb", &Vec::<String>::new());
    context.insert("attachments_url", &ARCHIVE_URL);
    context.insert("management_url", &ARCHIVE_MANAGEMENT);
    context.insert("attachment_csrf", &archive_form_token(&headers)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    context.insert("confirmation", &preview.token);
    context.insert("target_id", &query.id);
    context.insert("action", &query.action.as_str());
    context.insert("is_restore", &(query.action == TrashAction::Restore));
    context.insert("is_purge", &(query.action == TrashAction::Purge));
    context.insert("pending", &preview.pending);
    context.insert("action_label", &label);
    context.insert("action_question", &question);
    context.insert("active", &preview.active);
    context.insert("file_name", &preview.file_name);
    context.insert("image_url", &image_url);
    context.insert("size_label", &size_label(u64::try_from(preview.size_bytes).unwrap_or(0)));
    context.insert("used_by", &used_by);
    context.insert("stale", &false);
    Ok(no_store(render_template(&state, "attachment_confirm.html", context).await?))
}

pub async fn archive_manage_apply(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    headers: HeaderMap,
    Form(form): Form<ManageForm>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(archive_problem((StatusCode::UNAUTHORIZED, "Devi effettuare il login.")));
    };
    if !can_edit_protected(user.role) ||
        archive_form_token(&headers).as_deref() != Some(form.csrf.as_str()) {
        return Ok(archive_forbidden());
    }
    if form.confirmation.len() != 64 || !form.confirmation.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Ok(archive_problem((StatusCode::BAD_REQUEST, "Conferma non valida.")));
    }
    let scope = archive_scope(&headers).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    match attachment_trash::archive_apply(
        &state.database, &storage, &session_actor(&headers, user.id)?, form.action, form.id,
        TrashConfirmation { scope: &scope, token: &form.confirmation },
    ).await {
        Ok(()) => Ok(archive_notice(match form.action {
            TrashAction::Trash => "trashed=1",
            TrashAction::Restore => "restored=1",
            TrashAction::Purge => "purged=1",
        })),
        Err(error) => Ok(archive_problem(trash_problem(error))),
    }
}

pub async fn archive_replace_show(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !user.can_contribute || !can_edit_protected(user.role) { return Ok(archive_forbidden()); }
    let scope = archive_scope(&headers).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let (file, preview) = match attachment_publication::archive_replacement_preview(&state.database, user.id, id, &scope).await {
        Ok(preview) => preview,
        Err(error) => return Ok(archive_problem(publication_problem(error))),
    };
    let used_by = preview.used_by.into_iter().map(|(id, path)| usage_page(0, id, path)).collect::<Vec<_>>();
    let mut context = tera::Context::new();
    insert_navigation_context(&mut context, Some(&user));
    context.insert("id", &id);
    context.insert("file_name", &file.file_name);
    context.insert("origin", &file.detached_from_path);
    context.insert("active", &file.active_storage_key.is_some());
    context.insert("image_url", &format!("/~media/{id}/{}", file.file_name));
    context.insert("used_by", &used_by);
    context.insert("csrf", &archive_form_token(&headers)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    context.insert("confirmation", &preview.token);
    context.insert("max_upload_label", &size_label(storage.max_upload_bytes()));
    Ok(no_store(render_template(&state, "attachment_archive_replace.html", context).await?))
}

pub async fn archive_replace_apply(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    multipart: Multipart,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(archive_problem((StatusCode::UNAUTHORIZED, "Devi effettuare il login.")));
    };
    if !user.can_contribute || !can_edit_protected(user.role) { return Ok(archive_forbidden()); }
    let expected_token = archive_form_token(&headers).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let Ok(_slot) = UPLOAD_SLOTS.try_acquire() else {
        return Ok(archive_problem((StatusCode::SERVICE_UNAVAILABLE, "Ci sono altri caricamenti in corso. Riprova tra poco.")));
    };
    let result = tokio::time::timeout(FORM_TIMEOUT, read_form(multipart, &expected_token, storage.max_upload_bytes() as usize)).await;
    let (name, data, confirmation) = match result {
        Ok(Ok(value)) => value,
        Ok(Err(problem)) => return Ok(archive_problem(problem)),
        Err(_) => return Ok(archive_problem((StatusCode::REQUEST_TIMEOUT, "Tempo disponibile per il caricamento scaduto."))),
    };
    let Some(token) = confirmation else {
        return Ok(archive_problem((StatusCode::BAD_REQUEST, "Conferma non valida.")));
    };
    let Some(still_authenticated) = current_user(&state, &headers).await? else {
        return Ok(archive_problem((StatusCode::UNAUTHORIZED, "Sessione scaduta.")));
    };
    if still_authenticated.id != user.id || !can_edit_protected(still_authenticated.role) {
        return Ok(archive_forbidden());
    }
    let scope = archive_scope(&headers).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    match attachment_publication::archive_publish(
        &state.database, &storage, id, &session_actor(&headers, user.id)?, &name,
        ReplacementConfirmation { token, session_scope: scope }, data,
    ).await {
        Ok(file) => Ok(archive_notice(&format!("{}=1#allegato-{}", if file.replaced { "replaced" } else { "uploaded" }, file.id))),
        Err(PublishError::InvalidName) => Ok(archive_problem((StatusCode::BAD_REQUEST, "Utilizza un'immagine con lo stesso nome del file selezionato nell'archivio."))),
        Err(error) => Ok(archive_problem(publication_problem(error))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::auth::UserRole;

    #[test]
    fn size_labels_keep_existing_units_and_rounding() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1 KiB"),
            (1536, "1.5 KiB"),
            (2048, "2 KiB"),
            (1048576, "1 MiB"),
            (1572864, "1.5 MiB"),
            (2097152, "2 MiB"),
        ] {
            assert_eq!(size_label(bytes), expected);
        }
    }

    #[test]
    fn archive_hides_only_verified_unused_inactive_identities() {
        for active in [false, true] {
            for complete in [false, true] {
                for used in [false, true] {
                    let hidden = !active && complete && !used;
                    assert_eq!(archive_identity_visible(active, complete, used), !hidden);
                }
            }
        }
    }

    #[test]
    fn protected_page_upload_policy_and_url_encoding() {
        let mut page = OwnerPage { id: 1, title: "Test".into(), is_protected: 0, is_hidden: false, write_restricted: 0, trashed_at: None, trash_reason: None };
        let user = CurrentUser { id: 1, nickname: "user".into(), role: UserRole::User, can_contribute: true };
        let staff = CurrentUser { id: 2, nickname: "staff".into(), role: UserRole::Staff, can_contribute: true };
        assert!(!may_upload(&page, None));
        assert!(may_upload(&page, Some(&user)));
        page.is_protected = 1;
        page.write_restricted = 1;
        assert!(!may_upload(&page, Some(&user)));
        assert!(may_upload(&page, Some(&staff)));
        assert_eq!(service_url("Hardware/Unità"), "/~allegati/Hardware/Unit%C3%A0");
    }
}
