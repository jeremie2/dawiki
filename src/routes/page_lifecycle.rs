//! Reversible page lifecycle. Only staff/admin can change the state.
//! The page and all of its dependents keep their identities.
use std::sync::Arc;

use axum::{
    extract::{Form, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use tera::Context;

use crate::{app_state::AppState, edit_locks, error::AppError, page_path::normalize_page_path, revision_store};
use super::{
    auth::{contribution_session, current_user, current_user_on, lifecycle_form_token},
    pages::{can_edit_protected, can_read_hidden, insert_navigation_context, normalize_revision_comment, page_view_context, render_template, AppResult},
};

#[derive(sqlx::FromRow)]
struct PageState {
    id: i64,
    title: String,
    trashed_at: Option<String>,
    trash_reason: Option<String>,
    current_revision: i64,
}

async fn lookup(connection: &mut SqliteConnection, path: &str) -> Result<PageState, AppError> {
    sqlx::query_as::<_, PageState>(
        "SELECT id, title, trashed_at, trash_reason,
                (SELECT COALESCE(MAX(revision_number), 0) FROM page_revisions WHERE page_id = pages.id)
                    AS current_revision
         FROM pages WHERE path = ?",
    ).bind(path).fetch_optional(connection).await?
        .ok_or_else(|| AppError::NotFound(format!("La pagina /{path} non esiste.")))
}

#[derive(sqlx::FromRow, Serialize)]
struct TrashedPage {
    path: String,
    trashed_at: String,
    author: Option<String>,
    trash_reason: Option<String>,
}

#[derive(Deserialize)]
pub struct TrashQuery { deleted: Option<u8> }

const TRASH_LIST_SQL: &str = "
    SELECT p.path, p.trashed_at, u.nickname AS author,
           CASE WHEN p.is_hidden=0 OR ?1 THEN p.trash_reason END AS trash_reason
    FROM pages p LEFT JOIN users u ON u.id = p.trashed_by
    WHERE p.trashed_at IS NOT NULL
    ORDER BY p.trashed_at DESC, p.id DESC";

/// Public list, newest first. No mutation or bulk actions.
pub async fn list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<TrashQuery>,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, &headers).await?;
    let pages = sqlx::query_as::<_, TrashedPage>(TRASH_LIST_SQL)
        .bind(can_read_hidden(user.as_ref())).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut context = Context::new();
    insert_navigation_context(&mut context, user.as_ref());
    context.insert("trashed_pages", &pages);
    let staff = user.as_ref().is_some_and(|u| can_edit_protected(u.role));

    context.insert("deleted", &(staff && query.deleted == Some(1)));
    context.insert("show_page_trash", &true);
    render_template(&state, "page_trash.html", context).await
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn forbidden() -> Response {
    no_store((StatusCode::FORBIDDEN, "Solo staff e amministratori possono cestinare o ripristinare pagine.").into_response())
}

fn locked(nickname: &str) -> Response {
    no_store((StatusCode::CONFLICT, format!("Pagina in modifica da {nickname}. Riprova dopo il rilascio del blocco.")).into_response())
}

fn changed() -> Response {
    no_store((StatusCode::CONFLICT, "La pagina o il suo stato sono cambiati. Torna alla pagina e riapri la conferma.").into_response())
}

/// GET is a read-only confirmation. POST checks the form again under a write transaction.
pub async fn show(
    State(state): State<Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, &headers).await? else {
        return Ok(Redirect::to("/~login").into_response());
    };
    if !user.can_contribute || !can_edit_protected(user.role) {
        return Ok(forbidden());
    }
    let path = normalize_page_path(&raw_path).map_err(|e| AppError::BadRequest(e.to_string()))?;
    let page = lookup(&mut tx, &path).await?;
    if let Some(lock) = edit_locks::active_lock(&mut tx, page.id).await? {
        return Ok(locked(&lock.nickname));
    }
    tx.commit().await?;

    let mut context = page_view_context(&path, &page.title, "", "");
    insert_navigation_context(&mut context, Some(&user));
    context.insert("page_trashed_at", &page.trashed_at);
    context.insert("page_trash_reason", &page.trash_reason);
    context.insert("page_id", &page.id);
    context.insert("expected_revision", &page.current_revision);
    context.insert("is_restore", &page.trashed_at.is_some());
    context.insert("lifecycle_url", &format!("/~stato-pagina/{path}"));
    context.insert("csrf", &lifecycle_form_token(&headers, page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    Ok(no_store(render_template(&state, "page_lifecycle_confirm.html", context).await?))
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum LifecycleAction {
    Trash,
    Restore,
}

#[derive(Deserialize)]
pub struct LifecycleForm {
    page_id: i64,
    expected_revision: i64,
    csrf: String,
    action: LifecycleAction,
    #[serde(default)]
    comment: String,
}

/// Serialize against lease acquisition, content restore/save and attachment writes.
/// A repeated or stale confirmation cannot toggle the current state.
pub async fn apply(
    State(state): State<Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
    Form(form): Form<LifecycleForm>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    if !can_edit_protected(user.role) ||
        lifecycle_form_token(&headers, form.page_id).as_deref() != Some(form.csrf.as_str())
    {
        return Ok(forbidden());
    }
    let path = normalize_page_path(&raw_path).map_err(|e| AppError::BadRequest(e.to_string()))?;
    let comment = normalize_revision_comment(&form.comment)?;
    if comment.is_some_and(|c| c.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))) {
        return Err(AppError::BadRequest("La motivazione deve essere su una sola riga.".into()));
    }
    let trash = form.action == LifecycleAction::Trash;
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(forbidden());
    }
    // The role may have changed since current_user() or the confirmation GET.
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id = ? AND role IN ('staff', 'admin'))",
    ).bind(user.id).fetch_one(&mut *tx).await?;
    if !allowed {
        return Ok(forbidden());
    }
    let page = lookup(&mut tx, &path).await?;
    if page.id != form.page_id || page.current_revision != form.expected_revision ||
        page.trashed_at.is_some() == trash
    {
        return Ok(changed());
    }
    if let Some(lock) = edit_locks::active_lock(&mut tx, page.id).await? {
        return Ok(locked(&lock.nickname));
    }
    if trash {
        sqlx::query("UPDATE pages SET trashed_at = CURRENT_TIMESTAMP, trashed_by = ?,
            trash_reason = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
            .bind(user.id).bind(comment).bind(page.id).execute(&mut *tx).await?;
    } else {
        sqlx::query("UPDATE pages SET trashed_at = NULL, trashed_by = NULL,
            trash_reason = NULL, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
            .bind(page.id).execute(&mut *tx).await?;
    }
    revision_store::record_page_lifecycle_change(&mut tx, page.id, user.id, trash, comment).await?;
    tx.commit().await?;

    // Encode non-ASCII path segments before writing a Location header.
    let mut url = url::Url::parse("http://localhost/").expect("constant URL");
    url.set_path(&format!("/{path}"));
    Ok(no_store(Redirect::to(url.path()).into_response()))
}
