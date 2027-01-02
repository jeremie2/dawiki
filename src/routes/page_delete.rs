//! Permanent page deletion: explicit snapshot, role and lock checks, one
//! serialized metadata transaction. No file is ever unlinked here.
use std::sync::Arc;
use axum::{
    extract::{Form, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

use crate::{
    app_state::AppState, attachment_publication, attachment_trash, attachments,
    edit_locks, error::AppError, page_path::normalize_writable_page_path,
    render_cache::RENDER_VERSION,
};
use super::{
    auth::{contribution_session, current_user, current_user_on, page_delete_form_token, page_delete_scope},
    pages::{can_edit_protected, insert_navigation_context, page_view_context, render_template, AppResult, HOME_PAGE_PATH},
};

#[derive(sqlx::FromRow, Serialize)]
struct Page {
    id: i64,
    title: String,
    updated_at: String,
    trashed_at: Option<String>,
    trash_reason: Option<String>,
    current_revision: i64,
}

#[derive(Serialize)]
struct Impact {
    id: i64,
    file_name: String,
    active: bool,
    used_by: Vec<String>,
    trash_count: usize,
}

struct Plan {
    page: Page,
    files: Vec<(attachments::Attachment, bool)>,
    impacts: Vec<Impact>,
    aliases: Vec<(i64, String)>,
    children: Vec<String>,
    token: String,
}

fn path_or_error(raw: &str) -> Result<String, AppError> {
    let path = normalize_writable_page_path(raw).map_err(|e| AppError::BadRequest(e.to_string()))?;
    if path == HOME_PAGE_PATH {
        return Err(AppError::BadRequest("La pagina iniziale non può essere eliminata.".into()));
    }
    Ok(path)
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn problem(status: StatusCode, text: impl Into<String>) -> Response {
    let message: String = text.into();
    no_store((status, message).into_response())
}

async fn lookup(connection: &mut SqliteConnection, path: &str) -> Result<Page, AppError> {
    sqlx::query_as::<_, Page>(
        "SELECT id,title,updated_at,trashed_at,trash_reason,
         (SELECT COALESCE(MAX(revision_number),0) FROM page_revisions WHERE page_id=pages.id) AS current_revision
         FROM pages WHERE path=?",
    ).bind(path).fetch_optional(connection).await?
        .ok_or_else(|| AppError::NotFound(format!("La pagina /{path} non esiste.")))
}

async fn plan(connection: &mut SqliteConnection, path: &str, page: Page, scope: &str) -> Result<Plan, AppError> {
    let aliases: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id,source_path FROM page_redirects WHERE target_page_id=? ORDER BY id",
    ).bind(page.id).fetch_all(&mut *connection).await?;
    let children: Vec<String> = sqlx::query_scalar(
        "SELECT path FROM pages WHERE substr(path,1,length(?)+1)=? || '/' ORDER BY path",
    ).bind(path).bind(path).fetch_all(&mut *connection).await?;
    let owned = attachments::list_owned(&mut *connection, page.id).await?;
    let trash = attachments::list_trash(&mut *connection, page.id).await?;

    // Include all owned identity metadata (active and inactive), trash rows,
    // pending flags, all matching references with page identities, redirects,
    // descendants and the page revision in the private fingerprint.
    let mut digest = Sha256::new();
    digest.update(serde_json::to_vec(&("dawiki-page-delete-v1", path, &page, &aliases, &children, &owned, &trash, scope))
        .expect("serializable deletion snapshot"));
    let mut files = Vec::new();
    let mut impacts = Vec::new();
    for file in owned {
        let used_by = attachments::pages_using(&mut *connection, file.id, &file.file_name).await?
            .into_iter().filter(|(id, _)| *id != page.id).collect::<Vec<_>>();
        digest.update(serde_json::to_vec(&(file.id, &used_by)).expect("serializable usage snapshot"));
        let shared = !used_by.is_empty();
        impacts.push(Impact {
            id: file.id,
            file_name: file.file_name.clone(),
            active: file.active_storage_key.is_some(),
            used_by: used_by.into_iter().map(|(_, path)| path).collect(),
            trash_count: trash.iter().filter(|row| row.attachment_id == file.id).count(),
        });
        files.push((file, shared));
    }
    Ok(Plan { page, files, impacts, aliases, children, token: format!("{:x}", digest.finalize()) })
}

pub async fn show(
    State(state): State<Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !user.can_contribute || !can_edit_protected(user.role) {
        return Ok(problem(StatusCode::FORBIDDEN, "Solo staff e amministratori possono eliminare pagine."));
    }
    let path = path_or_error(&raw_path)?;
    if !attachment_trash::staff_allowed(&mut tx, user.id).await? {
        return Ok(problem(StatusCode::FORBIDDEN, "Permessi non validi."));
    }
    let page = lookup(&mut tx, &path).await?;
    if let Some(lock) = edit_locks::active_lock(&mut tx, page.id).await? {
        return Ok(problem(StatusCode::CONFLICT, format!("Pagina in modifica da {}. Riprova dopo il rilascio del blocco.", lock.nickname)));
    }
    if !attachments::reference_index_complete(&mut tx, RENDER_VERSION).await? {
        return Ok(problem(StatusCode::CONFLICT, "L'indice dei riferimenti non è completo. Rigenera la cache prima di eliminare pagine."));
    }
    let scope = page_delete_scope(&headers, page.id).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let plan = plan(&mut tx, &path, page, &scope).await?;
    tx.commit().await?;

    let mut context = page_view_context(&path, &plan.page.title, "", "");
    insert_navigation_context(&mut context, Some(&user));
    context.insert("page_trashed_at", &plan.page.trashed_at);
    context.insert("page_trash_reason", &plan.page.trash_reason);
    context.insert("page_id", &plan.page.id);
    context.insert("confirmation", &plan.token);
    context.insert("csrf", &page_delete_form_token(&headers, plan.page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    context.insert("impacts", &plan.impacts);
    context.insert("aliases", &plan.aliases.iter().map(|(_, path)| path).collect::<Vec<_>>());
    context.insert("children", &plan.children);
    Ok(no_store(render_template(&state, "page_delete_confirm.html", context).await?))
}

#[derive(Deserialize)]
pub struct DeleteForm {
    page_id: i64,
    csrf: String,
    confirmation: String,
    confirmed: Option<u8>,
}

pub async fn apply(
    State(state): State<Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
    Form(form): Form<DeleteForm>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(problem(StatusCode::UNAUTHORIZED, "Devi effettuare il login."));
    };
    if !can_edit_protected(user.role) ||
        page_delete_form_token(&headers, form.page_id).as_deref() != Some(form.csrf.as_str()) {
        return Ok(problem(StatusCode::FORBIDDEN, "Permessi o sessione non validi."));
    }
    if form.confirmed != Some(1) || form.confirmation.len() != 64 {
        return Ok(problem(StatusCode::BAD_REQUEST, "Conferma esplicitamente l'eliminazione definitiva."));
    }
    let path = path_or_error(&raw_path)?;
    let scope = page_delete_scope(&headers, form.page_id).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(problem(StatusCode::FORBIDDEN, "Permessi o sessione non validi."));
    }
    if !attachment_trash::staff_allowed(&mut tx, user.id).await? {
        return Ok(problem(StatusCode::FORBIDDEN, "Permessi non validi."));
    }
    let page = lookup(&mut tx, &path).await?;
    if page.id != form.page_id {
        return Ok(problem(StatusCode::CONFLICT, "La pagina è cambiata. Riapri la conferma."));
    }
    if let Some(lock) = edit_locks::active_lock(&mut tx, page.id).await? {
        return Ok(problem(StatusCode::CONFLICT, format!("Pagina in modifica da {}. Riprova dopo il rilascio del blocco.", lock.nickname)));
    }
    if !attachments::reference_index_complete(&mut tx, RENDER_VERSION).await? {
        return Ok(problem(StatusCode::CONFLICT, "L'indice dei riferimenti non è completo. Rigenera la cache."));
    }
    let plan = plan(&mut tx, &path, page, &scope).await?;
    if plan.token != form.confirmation {
        return Ok(problem(StatusCode::CONFLICT, "La pagina, i redirect o gli allegati sono cambiati. Riapri la conferma."));
    }

    // Shared active images keep the exact same public URL and physical key.
    // Other active files become recoverable trash; detached identities retain
    // all historical/pending rows. None of these operations touches the disk.
    for (file, shared) in plan.files {
        if !shared && file.active_storage_key.is_some() {
            sqlx::query("UPDATE attachments SET active_storage_key=NULL,active_media_type=NULL,
                active_size_bytes=NULL,active_uploaded_at=NULL,active_uploaded_by=NULL WHERE id=?")
                .bind(file.id).execute(&mut *tx).await?;
            attachment_publication::record_discarded(&mut tx, &file, user.id).await.map_err(|error| {
                eprintln!("Impossibile cestinare allegato durante eliminazione pagina: {error:?}");
                AppError::Internal("Eliminazione interrotta: impossibile conservare un allegato.".into())
            })?;
        }
        let changed = sqlx::query("UPDATE attachments SET owner_page_id=NULL,detached_from_path=?,
            detached_at=CURRENT_TIMESTAMP,detached_by=? WHERE id=? AND owner_page_id=?")
            .bind(&path).bind(user.id).bind(file.id).bind(form.page_id).execute(&mut *tx).await?.rows_affected();
        if changed != 1 { return Err(AppError::Internal("Identità allegato non coerente.".into())); }
    }
    sqlx::query("DELETE FROM page_redirects WHERE target_page_id=?")
        .bind(form.page_id).execute(&mut *tx).await?;
    let removed = sqlx::query("DELETE FROM pages WHERE id=? AND path=?")
        .bind(form.page_id).bind(&path).execute(&mut *tx).await?.rows_affected();
    if removed != 1 { return Err(AppError::Internal("Eliminazione pagina non riuscita.".into())); }
    tx.commit().await?;

    // Return to the public trash list; never follow
    // a deleted alias.
    Ok(no_store(Redirect::to("/~cestino?deleted=1").into_response()))
}
