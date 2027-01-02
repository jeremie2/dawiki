//! Rename exactly one page, keeping its ID, all dependents and rendering.
use std::sync::Arc;
use axum::{
    extract::{Form, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;

use crate::{app_state::AppState, edit_locks, error::AppError,
    page_path::{encoded_page_url, normalize_page_path, normalize_writable_page_path, page_title_from_path}, revision_store};
use super::{
    auth::{contribution_session, current_user, current_user_on, rename_form_token},
    pages::{can_edit_protected, insert_navigation_context, page_view_context, render_template, AppResult, HOME_PAGE_PATH},
    redirects::{self, no_store, forbidden},
};

#[derive(sqlx::FromRow)]
struct RenamePage {
    id: i64,
    title: String,
    trashed_at: Option<String>,
    trash_reason: Option<String>,
    current_revision: i64,
}

async fn lookup(connection: &mut SqliteConnection, path: &str) -> Result<RenamePage, AppError> {
    sqlx::query_as::<_, RenamePage>(
        "SELECT id,title,trashed_at,trash_reason,
            (SELECT COALESCE(MAX(revision_number),0) FROM page_revisions WHERE page_id=pages.id) AS current_revision
         FROM pages WHERE path=?",
    ).bind(path).fetch_optional(connection).await?
        .ok_or_else(|| AppError::NotFound(format!("La pagina /{path} non esiste.")))
}

fn validate_source(path: &str) -> Result<(), AppError> {
    // The root route always serves Documentazione; never leave it dangling.
    if path == HOME_PAGE_PATH {
        return Err(AppError::BadRequest("Non è possibile rinominare la pagina iniziale.".into()));
    }
    Ok(())
}

fn locked(nickname: &str) -> Response {
    no_store((StatusCode::CONFLICT, format!("Pagina in modifica da {nickname}. Riprova dopo il rilascio del blocco.")).into_response())
}

fn renamed_title(title: &str, old_path: &str, new_path: &str) -> String {
    if title == page_title_from_path(old_path).as_str() {
        page_title_from_path(new_path)
    } else {
        title.to_string()
    }
}

pub async fn show(
    State(state): State<Arc<AppState>>, Path(raw_path): Path<String>, headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !user.can_contribute || !can_edit_protected(user.role) { return Ok(forbidden()); }
    let path = normalize_page_path(&raw_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    validate_source(&path)?;

    let page = lookup(&mut tx, &path).await?;
    if let Some(lock) = edit_locks::active_lock(&mut tx, page.id).await? {
        return Ok(locked(&lock.nickname));
    }
    // Literal prefix + slash: underscores in a page name are not SQL wildcards.
    let children = sqlx::query_scalar::<_, String>(
        "SELECT path FROM pages WHERE instr(path, ? || '/')=1 ORDER BY path",
    ).bind(&path).fetch_all(&mut *tx).await?;
    tx.commit().await?;

    let mut context = page_view_context(&path, &page.title, "", "");
    insert_navigation_context(&mut context, Some(&user));
    context.insert("page_trashed_at", &page.trashed_at);
    context.insert("page_trash_reason", &page.trash_reason);
    context.insert("page_id", &page.id);
    context.insert("expected_revision", &page.current_revision);
    context.insert("children", &children);
    context.insert("rename_url", &format!("/~rinomina/{path}"));
    context.insert("csrf", &rename_form_token(&headers, page.id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    Ok(no_store(render_template(&state, "page_rename.html", context).await?))
}

#[derive(Deserialize)]
pub struct RenameForm {
    page_id: i64,
    expected_revision: i64,
    new_path: String,
    csrf: String,
    #[serde(default)]
    create_redirect: Option<String>,
}

pub async fn apply(
    State(state): State<Arc<AppState>>, Path(raw_path): Path<String>, headers: HeaderMap,
    Form(form): Form<RenameForm>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    if !can_edit_protected(user.role) ||
        rename_form_token(&headers, form.page_id).as_deref() != Some(form.csrf.as_str())
    { return Ok(forbidden()); }

    let path = normalize_page_path(&raw_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    validate_source(&path)?;
    let new_path = normalize_writable_page_path(&form.new_path).map_err(|error| AppError::BadRequest(error.to_string()))?;
    if path == new_path {
        return Err(AppError::BadRequest("Il nuovo percorso coincide con quello attuale.".into()));
    }
    let create_redirect = match form.create_redirect.as_deref() {
        Some("1") => true,
        None => false,
        _ => return Err(AppError::BadRequest("Opzione redirect non valida.".into())),
    };
    if create_redirect { redirects::normalize_alias_source(&path)?; }

    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(forbidden());
    }
    if !redirects::staff_allowed(&mut tx, user.id).await? { return Ok(forbidden()); }
    let page = lookup(&mut tx, &path).await?;
    if page.id != form.page_id || page.current_revision != form.expected_revision {
        return Ok(no_store((StatusCode::CONFLICT, "La pagina è cambiata. Riapri la conferma di rinomina.").into_response()));
    }
    if let Some(lock) = edit_locks::active_lock(&mut tx, page.id).await? {
        return Ok(locked(&lock.nickname));
    }
    if redirects::path_occupied(&mut tx, &new_path).await? {
        return Err(AppError::Conflict(format!("Il percorso /{new_path} è già occupato da una pagina o da un redirect.")));
    }
    let title = renamed_title(&page.title, &path, &new_path);
    sqlx::query("UPDATE pages SET path=?,title=?,updated_at=CURRENT_TIMESTAMP WHERE id=?")
        .bind(&new_path).bind(&title).bind(page.id).execute(&mut *tx).await?;
    if create_redirect {
        redirects::insert_alias(&mut tx, &path, page.id, user.id).await?;
    }
    revision_store::record_page_rename(&mut tx, page.id, user.id, &path, &new_path).await?;
    tx.commit().await?;
    Ok(no_store(Redirect::to(&encoded_page_url(&new_path)).into_response()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_automatic_title_follows_new_leaf() {
        assert_eq!(renamed_title("Amd","Hardware/Video/Amd","Hardware/SchedeAMD"),"SchedeAMD");
        assert_eq!(renamed_title("Schede AMD","Hardware/Video/Amd","Hardware/SchedeAMD"),"Schede AMD");
        assert_eq!(renamed_title("Amd","Hardware/Video/Amd","Grafica/Amd"),"Amd");
        assert!(validate_source(HOME_PAGE_PATH).is_err());
    }
}
