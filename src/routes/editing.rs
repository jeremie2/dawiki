//! HTTP handlers for existing-page editing and temporary edit leases.

use std::sync::Arc;
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect},
    Json,
};
use serde::{Deserialize, Serialize};

use crate::{app_state::AppState, edit_locks, error::AppError, page_path::{normalize_page_path, page_title_from_path},
    page_metadata::{self, EditorMetadata, MetadataInput}, revision_store};
use crate::render_cache::{PreparedRender, RENDER_VERSION};
use super::{
    auth::{contribution_forbidden, contribution_session, current_user, current_user_on, edit_form_token, session_actor, session_token, token_hash},
    pages::{
        can_edit_restricted, can_edit_protected, insert_navigation_context,
        normalize_custom_title, normalize_revision_comment, page_editor_context, render_template,
        AppResult, SavePageResponse,
    },
};

/// The GET is read-only. The browser explicitly requests a lease via POST.
pub async fn show_edit_form(
    State(state): State<Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, &headers).await? else {
        return Ok(Redirect::to("/~login").into_response());
    };
    let path = normalize_page_path(&raw_path)
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let row = sqlx::query_as::<_, (i64, String, i64, i64)>(
        "SELECT p.id, p.title, p.effective_write_restricted,
                (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = p.id)
         FROM pages p WHERE p.path = ?",
    )
    .bind(&path)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((page_id, title, protection, base_revision)) = row else {
        return Err(AppError::NotFound(format!("La pagina /{path} non esiste.")));
    };
    if !user.can_contribute { return Ok(contribution_forbidden()); }
    if !can_edit_restricted(user.role, protection) {
        return Ok((StatusCode::FORBIDDEN, "Non hai i permessi per modificare questa pagina.").into_response());
    }

    // Read title, text, base revision and metadata in one consistent snapshot.
    let markdown: String = sqlx::query_scalar("SELECT markdown FROM pages WHERE id=? AND (effective_write_restricted=0 OR ?)")
        .bind(page_id).bind(can_edit_protected(user.role)).fetch_one(&mut *tx).await?;
    let metadata = page_metadata::load_current(&mut tx, page_id).await?;
    let editor_metadata = EditorMetadata::load(&mut tx, &metadata).await?;
    let recent_comments = revision_store::recent_comments(&mut tx, user.id).await?;
    tx.commit().await?;

    let mut context = page_editor_context(&format!("Modifica /{path}"), "edit", &path, &markdown);
    if title != page_title_from_path(&path) {
        context.insert("custom_title", &title);
    }
    insert_navigation_context(&mut context, Some(&user));
    context.insert("editor_metadata", &editor_metadata);
    context.insert("recent_comments", &recent_comments);
    context.insert("edit_page_id", &page_id);
    context.insert("edit_base_revision", &base_revision);
    context.insert("edit_csrf", &edit_form_token(&headers).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    let mut response = render_template(&state, "page_editor.html", context).await?;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[derive(Deserialize)]
pub struct AcquireRequest {
    page_id: i64,
    base_revision: i64,
    csrf: String,
}

#[derive(Serialize)]
struct LockResponse {
    token: String,
    base_revision: i64,
    expires_at: String,
    duration_seconds: u64,
}

#[derive(Serialize)]
struct LockConflictResponse {
    code: &'static str,
    nickname: String,
    expires_at: String,
    message: String,
}

/// Reserves the exact revision loaded by the browser.
pub async fn acquire_lock(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<AcquireRequest>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if edit_form_token(&headers).as_deref() != Some(request.csrf.as_str()) {
        return Ok((StatusCode::FORBIDDEN, "Sessione non valida. Riapri l’editor.").into_response());
    }
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(contribution_forbidden());
    }
    let lease = edit_locks::acquire(&mut tx, request.page_id, user.id, request.base_revision).await?;
    tx.commit().await?;
    match lease {
        Some(lease) => Ok(Json(LockResponse {
            token: lease.token,
            base_revision: lease.base_revision,
            expires_at: lease.expires_at,
            duration_seconds: edit_locks::LOCK_DURATION_SECONDS,
        }).into_response()),
        None => {
            let mut connection = state.database.acquire().await?;
            match edit_locks::active_lock(&mut connection, request.page_id).await? {
                Some(lock) => {
                    // SQLite stores UTC without an offset. Send an unambiguous
                    // ISO timestamp so the browser can display its local time.
                    let expires_at = format!("{}Z", lock.expires_at.replace(' ', "T"));
                    let message = format!("Pagina in modifica da {}. Scadenza del blocco: {} UTC. Riprova più tardi.", lock.nickname, lock.expires_at);
                    Ok((StatusCode::CONFLICT, Json(LockConflictResponse {
                        code: "lock_held",
                        nickname: lock.nickname,
                        expires_at,
                        message,
                    })).into_response())
                }
                None => Ok((StatusCode::CONFLICT, "Impossibile acquisire il blocco: la pagina, la revisione o i permessi sono cambiati. Riapri l’editor.").into_response()),
            }
        }
    }
}

#[derive(Deserialize)]
pub struct LeaseRequest {
    page_id: i64,
    token: String,
    csrf: String,
}

#[derive(Serialize)]
struct RenewalResponse {
    expires_at: String,
    duration_seconds: u64,
}

/// Renews only a live lease belonging to the authenticated editor.
pub async fn renew_lock(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<LeaseRequest>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Sessione scaduta. Conserva il testo prima di riaprire l’editor.").into_response());
    };
    if edit_form_token(&headers).as_deref() != Some(request.csrf.as_str()) {
        return Ok((StatusCode::FORBIDDEN, "Sessione non valida. Conserva il testo prima di riaprire l’editor.").into_response());
    }
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(contribution_forbidden());
    }
    let renewal = edit_locks::renew(&mut tx, request.page_id, user.id, &request.token).await?;
    tx.commit().await?;
    match renewal {
        Some(expires_at) => Ok(Json(RenewalResponse {
            expires_at,
            duration_seconds: edit_locks::LOCK_DURATION_SECONDS,
        }).into_response()),
        None => Ok((StatusCode::CONFLICT, "Blocco scaduto o non più valido. Puoi tentare di riacquisirlo senza perdere il testo.").into_response()),
    }
}

/// Cancel is idempotent and cannot release another editor's lease.
pub async fn release_lock(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<LeaseRequest>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    };
    if edit_form_token(&headers).as_deref() != Some(request.csrf.as_str()) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !session_actor(&headers, user.id)?.is_live(&mut tx).await? {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    edit_locks::release(&mut tx, request.page_id, user.id, &request.token).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
pub struct EditPagePayload {
    markdown: String,
    #[serde(default)]
    custom_title: Option<String>,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    metadata: Option<MetadataInput>,
    page_id: i64,
    base_revision: i64,
    token: String,
    csrf: String,
}

// A stale/unauthorized editor must not even compare guessed text with hidden
// Markdown in this advisory cache check. Evaluate the live permission first;
// SQLite CASE evaluates only the selected branch. The write guard below
// remains authoritative.
const REUSE_CACHE_SQL: &str = "
    SELECT EXISTS(SELECT 1 FROM pages p WHERE p.id=?1
      AND CASE WHEN EXISTS(
          SELECT 1 FROM user_sessions s JOIN user_moderation_policy u ON u.user_id=s.user_id
          WHERE s.user_id=?4 AND s.token_hash=?5 AND s.expires_at>CURRENT_TIMESTAMP
            AND u.can_contribute=1 AND (p.effective_write_restricted=0 OR u.role IN ('staff','admin'))
      ) THEN (p.markdown=?2 AND p.render_version=?3 AND p.html IS NOT NULL AND p.toc_html IS NOT NULL)
        ELSE 0 END)";

/// A successful save consumes its lease, even when the text is unchanged.
pub async fn update_page(
    State(state): State<Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<EditPagePayload>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login per modificare pagine.").into_response());
    };
    // Avoid preparing a new render for an account already in read-only mode.
    if !user.can_contribute { return Ok(contribution_forbidden()); }
    if edit_form_token(&headers).as_deref() != Some(payload.csrf.as_str()) {
        return Ok((StatusCode::FORBIDDEN, "Sessione non valida. Conserva il testo e riapri l’editor.").into_response());
    }
    let path = normalize_page_path(&raw_path)
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let comment = normalize_revision_comment(&payload.comment)?;
    // Omission preserves a stored title (older editors); an empty string resets it.
    let title = payload.custom_title.as_deref()
        .map(|value| normalize_custom_title(value, &path))
        .transpose()?;
    // Avoid rendering edits to metadata alone when the complete cache is current.
    // The preflight is advisory: update_snapshot rechecks under the write guard.
    let reuse_cache: bool = sqlx::query_scalar(REUSE_CACHE_SQL)
        .bind(payload.page_id).bind(&payload.markdown).bind(RENDER_VERSION)
        .bind(user.id).bind(session_token(&headers).map(token_hash))
        .fetch_one(&state.database).await?;
    let prepared = if reuse_cache { None } else { Some(PreparedRender::new(&payload.markdown)?) };
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(contribution_forbidden());
    }

    // Consume the lease only after checking the exact live session.
    let Some(page_id) = edit_locks::consume_for_save(
        &mut tx, payload.page_id, user.id, &payload.token, payload.base_revision, &path,
    ).await? else {
        return Ok((StatusCode::CONFLICT, "Blocco scaduto o non valido, revisione cambiata o permessi revocati. Il testo non è stato salvato. Puoi tentare di riacquisire il blocco senza ricaricare la pagina.").into_response());
    };

    // Validate after the guarded first write. On error the transaction rolls
    // back, including consumption of the lock.
    let metadata = match payload.metadata.as_ref() {
        Some(input) => Some(input.validate(&mut tx, Some(page_id)).await?),
        None => None,
    };
    revision_store::update_snapshot(
        &mut tx, revision_store::SnapshotUpdate {
            page_id,
            title: title.as_deref(),
            markdown: &payload.markdown,
            prepared: prepared.as_ref(),
            metadata: metadata.as_ref(),
            author_id: user.id,
            comment,
        },
    ).await?;
    tx.commit().await?;
    Ok(Json(SavePageResponse { redirect_url: format!("/{path}") }).into_response())
}
