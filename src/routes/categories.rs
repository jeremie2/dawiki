//! Public category browsing and staff-only catalog management.

use std::sync::Arc;
use axum::{
    extract::{Form, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
};
use serde::{Deserialize, Serialize};
use tera::Context;

use crate::{
    app_state::AppState,
    error::AppError,
    page_categories::{self, CategoryUsage, CATEGORY_GROUPS},
    page_path::{encoded_page_url, page_title_from_path},
};
use super::{
    auth::{category_form_token, category_staff_session, contribution_session, current_user, CurrentUser},
    pages::{can_edit_protected, insert_navigation_context, render_template, AppResult},
    redirects::{forbidden, no_store},
};

const MANAGEMENT: &str = "/~gestione-categorie";

#[derive(Serialize)]
struct CategoryEntry {
    id: i64,
    name: String,
    category_group: String,
    href: String,
    active_count: i64,
    trash_count: i64,
    revision_count: i64,
    can_delete: bool,
}

impl CategoryEntry {
    fn from_usage(row: &CategoryUsage, management: bool) -> Self {
        Self {
            id: row.id,
            name: row.name.clone(),
            category_group: row.category_group.clone(),
            href: page_categories::category_url(&row.name),
            active_count: row.active_count,
            // Public queries deliberately omit private counts.
            trash_count: (row.current_count - row.active_count).max(0),
            revision_count: row.revision_count,
            can_delete: management && row.current_count == 0 && row.revision_count == 0,
        }
    }
}

#[derive(Serialize)]
struct CategoryGroupView {
    key: &'static str,
    label: &'static str,
    categories: Vec<CategoryEntry>,
}

fn grouped(rows: &[CategoryUsage], management: bool) -> Vec<CategoryGroupView> {
    CATEGORY_GROUPS.into_iter().map(|(key, label)| {
        let mut categories: Vec<CategoryEntry> = rows.iter()
            .filter(|row| row.category_group == key)
            .map(|row| CategoryEntry::from_usage(row, management)).collect();
        categories.sort_by_key(|row| row.name.to_lowercase());
        CategoryGroupView { key, label, categories }
    }).collect()
}

fn context(user: Option<&CurrentUser>) -> Context {
    let mut context = Context::new();
    insert_navigation_context(&mut context, user);
    context.insert("show_category_service", &true);
    context
}

pub async fn index(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult {
    let user = current_user(&state, &headers).await?;
    let mut connection = state.database.acquire().await?;
    let rows = page_categories::usage(&mut connection, None, false).await?;
    drop(connection);
    let mut context = context(user.as_ref());
    context.insert("category_groups", &grouped(&rows, false));
    context.insert("has_categories", &(!rows.is_empty()));
    render_template(&state, "category_index.html", context).await
}

#[derive(Serialize)]
struct PageEntry {
    path: String,
    href: String,
    custom_title: Option<String>,
}

pub async fn view(
    State(state): State<Arc<AppState>>, Path(name): Path<String>, headers: HeaderMap,
) -> AppResult {
    let user = current_user(&state, &headers).await?;
    let mut tx = state.database.begin().await?;
    let category = page_categories::find_by_name(&mut tx, &name).await?
        .ok_or_else(|| AppError::NotFound("La categoria non esiste.".into()))?;
    let pages: Vec<PageEntry> = page_categories::public_pages(&mut tx, category.id).await?
        .into_iter().map(|page| PageEntry {
            href: encoded_page_url(&page.path),
            custom_title: (page.title != page_title_from_path(&page.path)).then_some(page.title),
            path: page.path,
        }).collect();
    tx.commit().await?;
    let mut context = context(user.as_ref());
    context.insert("category", &category);
    context.insert("pages", &pages);
    render_template(&state, "category_pages.html", context).await
}

pub async fn manage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !user.can_contribute || !can_edit_protected(user.role) { return Ok(forbidden()); }
    let mut connection = state.database.acquire().await?;
    let rows = page_categories::usage(&mut connection, None, true).await?;
    drop(connection);
    let mut context = context(Some(&user));
    context.insert("category_groups", &grouped(&rows, true));
    context.insert("has_categories", &(!rows.is_empty()));
    context.insert("csrf", &category_form_token(&headers, 0)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    Ok(no_store(render_template(&state, "category_management.html", context).await?))
}

pub async fn edit_form(
    State(state): State<Arc<AppState>>, Path(id): Path<i64>, headers: HeaderMap,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(no_store(Redirect::to("/~login").into_response()));
    };
    if !user.can_contribute || !can_edit_protected(user.role) { return Ok(forbidden()); }
    let mut connection = state.database.acquire().await?;
    let row = page_categories::usage(&mut connection, Some(id), true).await?
        .into_iter().next().ok_or_else(|| AppError::NotFound("La categoria non esiste più.".into()))?;
    drop(connection);
    let mut context = context(Some(&user));
    context.insert("category", &CategoryEntry::from_usage(&row, true));
    context.insert("category_groups", &grouped(&[], true));
    context.insert("csrf", &category_form_token(&headers, id)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    Ok(no_store(render_template(&state, "category_edit.html", context).await?))
}

#[derive(Deserialize)]
pub struct CreateCategoryForm {
    name: String,
    category_group: String,
    csrf: String,
}

#[derive(Deserialize)]
pub struct UpdateCategoryForm {
    name: String,
    category_group: String,
    expected_name: String,
    expected_group: String,
    csrf: String,
}

#[derive(Deserialize)]
pub struct DeleteCategoryForm {
    expected_name: String,
    expected_group: String,
    csrf: String,
}

enum Mutation {
    Create(CreateCategoryForm),
    Update(i64, UpdateCategoryForm),
    Delete(i64, DeleteCategoryForm),
}

impl Mutation {
    fn identity(&self) -> i64 {
        match self { Self::Create(_) => 0, Self::Update(id, _) | Self::Delete(id, _) => *id }
    }

    fn csrf(&self) -> &str {
        match self {
            Self::Create(form) => &form.csrf,
            Self::Update(_, form) => &form.csrf,
            Self::Delete(_, form) => &form.csrf,
        }
    }
}

async fn checked_usage(
    connection: &mut sqlx::SqliteConnection, id: i64, name: &str, group: &str,
) -> Result<CategoryUsage, AppError> {
    let row = page_categories::usage(connection, Some(id), true).await?
        .into_iter().next().ok_or_else(|| AppError::NotFound("La categoria non esiste più.".into()))?;
    // Exact comparison also catches a concurrent change in capitalization.
    if row.name != name || row.category_group != group {
        return Err(AppError::Conflict("La categoria è stata modificata nel frattempo. Riapri il modulo.".into()));
    }
    Ok(row)
}

async fn mutate(state: &AppState, headers: &HeaderMap, mutation: Mutation) -> AppResult {
    let Some(user) = current_user(state, headers).await? else {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response()));
    };
    if !can_edit_protected(user.role)
        || category_form_token(headers, mutation.identity()).as_deref() != Some(mutation.csrf())
    {
        return Ok(forbidden());
    }

    // Serialize catalog edits with page edits, and re-check the live session
    // and role before touching any catalog row or association.
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, headers, user.id).await?
        || !category_staff_session(&mut tx, headers, user.id).await? {
        return Ok(forbidden());
    }

    match mutation {
        Mutation::Create(form) => {
            let name = page_categories::normalize_name(&form.name)?;
            page_categories::validate_group(&form.category_group)?;
            page_categories::ensure_unique(&mut tx, &name, None).await?;
            sqlx::query("INSERT INTO categories(name,category_group) VALUES(?,?)")
                .bind(&name).bind(&form.category_group).execute(&mut *tx).await?;
        }
        Mutation::Update(id, form) => {
            let name = page_categories::normalize_name(&form.name)?;
            page_categories::validate_group(&form.category_group)?;
            let previous = checked_usage(&mut tx, id, &form.expected_name, &form.expected_group).await?;
            page_categories::ensure_unique(&mut tx, &name, Some(id)).await?;
            if previous.name != name || previous.category_group != form.category_group {
                // IDs and page/revision associations remain untouched.
                sqlx::query("UPDATE categories SET name=?,category_group=? WHERE id=?")
                    .bind(&name).bind(&form.category_group).bind(id).execute(&mut *tx).await?;
            }
        }
        Mutation::Delete(id, form) => {
            let row = checked_usage(&mut tx, id, &form.expected_name, &form.expected_group).await?;
            if row.current_count != 0 || row.revision_count != 0 {
                return Err(AppError::Conflict(
                    "La categoria è ancora associata a pagine o revisioni e non può essere eliminata.".into()
                ));
            }
            // FK RESTRICT is the database backstop, even for historical rows.
            sqlx::query("DELETE FROM categories WHERE id=?")
                .bind(id).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(no_store(Redirect::to(MANAGEMENT).into_response()))
}

pub async fn create(
    State(state): State<Arc<AppState>>, headers: HeaderMap, Form(form): Form<CreateCategoryForm>,
) -> AppResult {
    mutate(&state, &headers, Mutation::Create(form)).await
}

pub async fn update(
    State(state): State<Arc<AppState>>, Path(id): Path<i64>, headers: HeaderMap, Form(form): Form<UpdateCategoryForm>,
) -> AppResult {
    mutate(&state, &headers, Mutation::Update(id, form)).await
}

pub async fn remove(
    State(state): State<Arc<AppState>>, Path(id): Path<i64>, headers: HeaderMap, Form(form): Form<DeleteCategoryForm>,
) -> AppResult {
    mutate(&state, &headers, Mutation::Delete(id, form)).await
}
