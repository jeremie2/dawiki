//! Change the independent content-visibility flag without editing a wiki revision.
use std::sync::Arc;

use axum::{
    extract::{rejection::FormRejection, Form, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;

use crate::{app_state::AppState, error::AppError, page_path::{encoded_page_url, normalize_page_path}};
use super::{
    admin::normalize_reason,
    auth::{contribution_session, current_user, current_user_on, visibility_form_token},
    pages::{can_edit_protected, insert_navigation_context, page_view_context, render_template, AppResult},
    redirects::{no_store, staff_allowed},
};

#[derive(sqlx::FromRow)]
struct VisibilityState {
    id: i64,
    title: String,
    is_hidden: bool,
    trashed_at: Option<String>,
    trash_reason: Option<String>,
    visibility_version: i64,
}

const LOOKUP_SQL: &str = "
    SELECT id,title,is_hidden,trashed_at,trash_reason,visibility_version FROM pages WHERE path=?";
const UPDATE_VISIBILITY_SQL: &str = "
    UPDATE pages SET is_hidden=?1
    WHERE id=?2 AND path=?3 AND visibility_version=?4 AND is_hidden<>?1";
const RELEASE_EXCLUDED_LOCK_SQL: &str = "
    DELETE FROM page_edit_locks WHERE page_id=?
    AND NOT EXISTS(SELECT 1 FROM user_moderation_policy p
        WHERE p.user_id=page_edit_locks.user_id AND p.can_contribute=1 AND p.role IN ('staff','admin'))";
const INSERT_VISIBILITY_LOG_SQL: &str = "
    INSERT INTO page_visibility_changes(actor_id,page_id,page_path,old_hidden,new_hidden,reason)
    VALUES(?,?,?,?,?,?)";

async fn lookup(connection: &mut SqliteConnection, path: &str) -> Result<VisibilityState, AppError> {
    sqlx::query_as::<_, VisibilityState>(LOOKUP_SQL)
        .bind(path).fetch_optional(connection).await?
        .ok_or_else(|| AppError::NotFound(format!("La pagina /{path} non esiste.")))
}

fn forbidden() -> Response {
    (StatusCode::FORBIDDEN, "Solo staff e amministratori autorizzati possono modificare la visibilità delle pagine.").into_response()
}

fn changed() -> Response {
    (StatusCode::CONFLICT, "La pagina o la sua visibilità sono cambiate. Torna alla pagina e riapri la conferma.").into_response()
}

pub async fn show(
    State(state): State<Arc<AppState>>, Path(raw_path): Path<String>, headers: HeaderMap,
) -> Response {
    no_store(show_inner(&state, &raw_path, &headers).await.unwrap_or_else(IntoResponse::into_response))
}

async fn show_inner(state: &AppState, raw_path: &str, headers: &HeaderMap) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, headers).await? else {
        return Ok(Redirect::to("/~login").into_response());
    };
    if !user.can_contribute || !can_edit_protected(user.role) {
        return Ok(forbidden());
    }
    let path = normalize_page_path(raw_path).map_err(|e| AppError::BadRequest(e.to_string()))?;
    let page = lookup(&mut tx, &path).await?;
    tx.commit().await?;
    let csrf = visibility_form_token(headers, page.id, page.visibility_version)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let mut context = page_view_context(&path, &page.title, "", "");
    insert_navigation_context(&mut context, Some(&user));
    context.insert("is_hidden", &page.is_hidden);
    context.insert("page_trashed_at", &page.trashed_at);
    context.insert("page_trash_reason", &page.trash_reason);
    context.insert("page_id", &page.id);
    context.insert("expected_version", &page.visibility_version);
    context.insert("visibility_url", &format!("/~visibilita{}", encoded_page_url(&path)));
    context.insert("page_url", &encoded_page_url(&path));
    context.insert("csrf", &csrf);
    render_template(state, "page_visibility_confirm.html", context).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisibilityForm {
    page_id: i64,
    expected_version: i64,
    hidden: i64,
    csrf: String,
    #[serde(default)]
    reason: String,
}

pub async fn apply(
    State(state): State<Arc<AppState>>, Path(raw_path): Path<String>, headers: HeaderMap,
    form: Result<Form<VisibilityForm>, FormRejection>,
) -> Response {
    no_store(apply_inner(&state, &raw_path, &headers, form).await.unwrap_or_else(IntoResponse::into_response))
}

async fn apply_inner(
    state: &AppState, raw_path: &str, headers: &HeaderMap,
    form: Result<Form<VisibilityForm>, FormRejection>,
) -> AppResult {
    let Some(user) = current_user(state, headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if !user.can_contribute || !can_edit_protected(user.role) {
        return Ok(forbidden());
    }
    let Form(form) = form.map_err(|_| AppError::BadRequest("Modulo di visibilità non valido.".into()))?;
    if form.page_id <= 0 || form.expected_version < 0 ||
        visibility_form_token(headers, form.page_id, form.expected_version).as_deref() != Some(form.csrf.as_str())
    {
        return Ok(forbidden());
    }
    if !matches!(form.hidden, 0 | 1) {
        return Err(AppError::BadRequest("Stato di visibilità non valido.".into()));
    }
    let desired = form.hidden == 1;
    let path = normalize_page_path(raw_path).map_err(|e| AppError::BadRequest(e.to_string()))?;
    let reason = normalize_reason(&form.reason)?;

    // Serialize against saves, lease acquisition, ACL/lifecycle changes,
    // admin policy changes, deletion and rename.
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, headers, user.id).await?
        || !staff_allowed(&mut tx, user.id).await?
    {
        return Ok(forbidden());
    }
    let page = lookup(&mut tx, &path).await?;
    if page.id != form.page_id || page.visibility_version != form.expected_version
        || page.is_hidden == desired
    {
        return Ok(changed());
    }
    let updated = sqlx::query(UPDATE_VISIBILITY_SQL)
        .bind(desired).bind(page.id).bind(&path).bind(form.expected_version)
        .execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Ok(changed());
    }
    // When hiding, retain only leases whose owners may still contribute
    // to this page. In particular, do NOT revoke a permitted staff/admin lock.
    if desired {
        sqlx::query(RELEASE_EXCLUDED_LOCK_SQL).bind(page.id).execute(&mut *tx).await?;
    }
    sqlx::query(INSERT_VISIBILITY_LOG_SQL)
        .bind(user.id).bind(page.id).bind(&path).bind(page.is_hidden)
        .bind(desired).bind(reason).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(&encoded_page_url(&path)).into_response())
}
