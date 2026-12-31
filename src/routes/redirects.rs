//! Page aliases. All targets are real page IDs, never other aliases.
use std::sync::Arc;
use axum::{
    extract::{Form, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use tera::Context;

use crate::{app_state::AppState, error::AppError, page_path::{encoded_page_url, normalize_writable_page_path}};
use super::{
    auth::{contribution_session, current_user, redirects_form_token},
    pages::{can_edit_protected, insert_navigation_context, render_template, AppResult, HOME_PAGE_PATH},
};

/// Look up the current canonical path in the same snapshot as the page lookup.
pub(super) async fn resolve(connection: &mut SqliteConnection, source: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT p.path FROM page_redirects r JOIN pages p ON p.id=r.target_page_id WHERE r.source_path=?",
    ).bind(source).fetch_optional(connection).await
}

pub(super) fn page_redirect(target: &str) -> Response {
    // Mutable aliases must not create persistent browser-cached redirect chains.
    no_store(Redirect::temporary(&encoded_page_url(target)).into_response())
}

pub(super) async fn path_occupied(connection: &mut SqliteConnection, path: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pages WHERE path=? UNION ALL SELECT 1 FROM page_redirects WHERE source_path=?)",
    ).bind(path).bind(path).fetch_one(connection).await
}

pub(super) async fn alias_exists(connection: &mut SqliteConnection, path: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM page_redirects WHERE source_path=?)")
        .bind(path).fetch_one(connection).await
}

/// Called only after taking a SQLite write transaction.
pub(super) async fn staff_allowed(connection: &mut SqliteConnection, actor: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND role IN ('staff','admin'))")
        .bind(actor).fetch_one(connection).await
}

pub(super) fn normalize_alias_source(raw: &str) -> Result<String, AppError> {
    let path = normalize_writable_page_path(raw).map_err(|error| AppError::BadRequest(error.to_string()))?;
    if path == HOME_PAGE_PATH {
        return Err(AppError::BadRequest("Il percorso della pagina iniziale è riservato.".into()));
    }
    Ok(path)
}

pub(super) async fn insert_alias(
    connection: &mut SqliteConnection, source: &str, page_id: i64, actor: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO page_redirects(source_path,target_page_id,created_by) VALUES(?,?,?)")
        .bind(source).bind(page_id).bind(actor).execute(connection).await?;
    Ok(())
}

pub(super) fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(super) fn forbidden() -> Response {
    no_store((StatusCode::FORBIDDEN, "Operazione riservata a staff e amministratori.").into_response())
}

#[derive(sqlx::FromRow, Serialize)]
struct RedirectRow {
    id: i64,
    source_path: String,
    target_path: String,
    created_at: String,
    author: Option<String>,
}

pub async fn list(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !user.can_contribute || !can_edit_protected(user.role) { return Ok(forbidden()); }

    let aliases = sqlx::query_as::<_, RedirectRow>(
        "SELECT r.id,r.source_path,p.path AS target_path,r.created_at,u.nickname AS author
         FROM page_redirects r JOIN pages p ON p.id=r.target_page_id
         LEFT JOIN users u ON u.id=r.created_by ORDER BY r.source_path",
    ).fetch_all(&state.database).await?;
    let mut context = Context::new();
    insert_navigation_context(&mut context, Some(&user));
    context.insert("redirects", &aliases);
    context.insert("csrf", &redirects_form_token(&headers)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    Ok(no_store(render_template(&state, "page_redirects.html", context).await?))
}

#[derive(Deserialize)]
pub struct CreateRedirectForm {
    source_path: String,
    target_path: String,
    csrf: String,
}

pub async fn create(
    State(state): State<Arc<AppState>>, headers: HeaderMap, Form(form): Form<CreateRedirectForm>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    if !can_edit_protected(user.role) ||
        redirects_form_token(&headers).as_deref() != Some(form.csrf.as_str())
    { return Ok(forbidden()); }

    let source = normalize_alias_source(&form.source_path)?;
    let target = normalize_writable_page_path(&form.target_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(forbidden());
    }
    if !staff_allowed(&mut tx, user.id).await? { return Ok(forbidden()); }
    if path_occupied(&mut tx, &source).await? {
        return Err(AppError::Conflict(format!("Il percorso /{source} è già occupato da una pagina o da un redirect.")));
    }
    // An alias-to-alias form is rejected, never followed.
    let target_id = sqlx::query_scalar::<_, i64>("SELECT id FROM pages WHERE path=?")
        .bind(&target).fetch_optional(&mut *tx).await?
        .ok_or_else(|| AppError::BadRequest("La destinazione deve essere una pagina esistente, non un redirect.".into()))?;
    insert_alias(&mut tx, &source, target_id, user.id).await?;
    tx.commit().await?;
    Ok(no_store(Redirect::to("/~redirect").into_response()))
}

#[derive(Deserialize)]
pub struct RemoveRedirectForm {
    id: i64,
    csrf: String,
}

pub async fn remove(
    State(state): State<Arc<AppState>>, headers: HeaderMap, Form(form): Form<RemoveRedirectForm>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    if !can_edit_protected(user.role) ||
        redirects_form_token(&headers).as_deref() != Some(form.csrf.as_str())
    { return Ok(forbidden()); }
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(forbidden());
    }
    if !staff_allowed(&mut tx, user.id).await? { return Ok(forbidden()); }
    // AUTOINCREMENT prevents an old form from deleting a recreated alias.
    let deleted = sqlx::query("DELETE FROM page_redirects WHERE id=?")
        .bind(form.id).execute(&mut *tx).await?;
    if deleted.rows_affected() != 1 {
        return Err(AppError::NotFound("Il redirect non esiste più.".into()));
    }
    tx.commit().await?;
    Ok(no_store(Redirect::to("/~redirect").into_response()))
}
