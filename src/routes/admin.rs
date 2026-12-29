//! Administrator-only service pages and read-only user directory.
use std::sync::Arc;

use axum::{
    extract::{rejection::QueryRejection, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use tera::Context;

use crate::{app_state::AppState, error::AppError};
use super::{
    auth::{current_user, CurrentUser, UserRole},
    pages::{insert_navigation_context, render_template, AppResult},
    redirects::no_store,
};

const USERS_PATH: &str = "/~admin/utenti";
const PAGE_SIZE: i64 = 50;
const COUNT_SQL: &str = "
    SELECT COUNT(*) FROM users u
    WHERE instr(lower(u.nickname), lower(?1)) > 0
      AND (?2 = '' OR u.role = ?2)";

// SQLx requires static SQL. Bind the chosen sort key and direction;
// numeric values remain numeric and only text uses NOCASE collation.
const USERS_SQL: &str = "
    WITH entries AS (
        SELECT u.id, u.nickname, u.role, u.created_at, u.last_login_at,
               (SELECT COUNT(*) FROM page_revisions r WHERE r.author_id = u.id) AS contributions,
               (SELECT MAX(r.created_at) FROM page_revisions r WHERE r.author_id = u.id) AS last_contribution
        FROM users u
        WHERE instr(lower(u.nickname), lower(?1)) > 0
          AND (?2 = '' OR u.role = ?2)
    ), sortable AS (
        SELECT *, CASE ?3
            WHEN 'nickname' THEN nickname
            WHEN 'role' THEN CASE role WHEN 'user' THEN 0 WHEN 'staff' THEN 1 ELSE 2 END
            WHEN 'created' THEN created_at
            WHEN 'login' THEN last_login_at
            WHEN 'activity' THEN last_contribution
            WHEN 'count' THEN contributions
        END AS sort_value
        FROM entries
    )
    SELECT nickname, role, created_at, last_login_at, contributions, last_contribution
    FROM sortable
    ORDER BY CASE WHEN ?4 = 'asc' THEN sort_value END COLLATE NOCASE ASC NULLS LAST,
             CASE WHEN ?4 = 'desc' THEN sort_value END COLLATE NOCASE DESC NULLS LAST,
             nickname COLLATE NOCASE, id
    LIMIT ?5 OFFSET ?6";

fn context(user: &CurrentUser) -> Context {
    let mut context = Context::new();
    insert_navigation_context(&mut context, Some(user));
    context
}

enum AdminAccess {
    Allowed(CurrentUser),
    Denied(Response),
}

async fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<AdminAccess, AppError> {
    match current_user(state, headers).await? {
        None => Ok(AdminAccess::Denied(Redirect::to("/~login").into_response())),
        Some(user) if user.role == UserRole::Admin => Ok(AdminAccess::Allowed(user)),
        Some(_) => Ok(AdminAccess::Denied((StatusCode::FORBIDDEN, "Operazione riservata agli amministratori.").into_response())),
    }
}

// Apply no-store also to denied access and application errors.
fn private_response(result: AppResult) -> Response {
    no_store(result.unwrap_or_else(IntoResponse::into_response))
}

pub async fn dashboard(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    private_response(dashboard_inner(&state, &headers).await)
}

async fn dashboard_inner(state: &AppState, headers: &HeaderMap) -> AppResult {
    let user = match require_admin(state, headers).await? {
        AdminAccess::Allowed(user) => user,
        AdminAccess::Denied(response) => return Ok(response),
    };
    render_template(&state.tera, "admin_dashboard.html", context(&user))
}

#[derive(Deserialize)]
#[serde(default)]
pub struct UserQuery {
    q: String,
    role: String,
    sort: String,
    direction: String,
    page: u32,
}

impl Default for UserQuery {
    fn default() -> Self {
        Self {
            q: String::new(), role: String::new(), sort: "nickname".into(),
            direction: "asc".into(), page: 1,
        }
    }
}

const COLUMNS: [(&str, &str); 6] = [
    ("nickname", "Nickname"),
    ("role", "Ruolo"),
    ("created", "Iscrizione"),
    ("login", "Ultimo login"),
    ("activity", "Ultimo contributo"),
    ("count", "Contributi"),
];

impl UserQuery {
    fn validate(&mut self) -> Result<(), AppError> {
        self.q = self.q.trim().to_owned();
        if self.q.encode_utf16().count() > 40 || self.q.chars().any(char::is_control)
            || !matches!(self.role.as_str(), "" | "user" | "staff" | "admin")
            || self.page == 0
        {
            return Err(AppError::BadRequest("Parametri di ricerca utenti non validi.".into()));
        }
        if !COLUMNS.iter().any(|(key, _)| *key == self.sort.as_str())
            || !matches!(self.direction.as_str(), "asc" | "desc")
        {
            return Err(AppError::BadRequest("Ordinamento non valido.".into()));
        }
        Ok(())
    }

    fn url(&self, sort: &str, direction: &str, page: u32) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("q", &self.q)
            .append_pair("role", &self.role)
            .append_pair("sort", sort)
            .append_pair("direction", direction)
            .append_pair("page", &page.to_string());
        format!("{USERS_PATH}?{}", query.finish())
    }

    fn columns(&self) -> Vec<Column> {
        COLUMNS.into_iter().map(|(key, label)| {
            let active = key == self.sort.as_str();
            let next_direction = if active && self.direction == "asc" { "desc" } else { "asc" };
            let aria_sort = if !active { "none" } else if self.direction == "asc" { "ascending" } else { "descending" };
            Column { label, aria_sort, href: self.url(key, next_direction, 1) }
        }).collect()
    }
}

#[derive(Serialize)]
struct Column {
    label: &'static str,
    aria_sort: &'static str,
    href: String,
}

#[derive(sqlx::FromRow, Serialize)]
struct UserEntry {
    nickname: String,
    role: String,
    created_at: String,
    last_login_at: Option<String>,
    last_contribution: Option<String>,
    contributions: i64,
}

pub async fn users(
    State(state): State<Arc<AppState>>, headers: HeaderMap, form: Result<Query<UserQuery>, QueryRejection>,
) -> Response {
    private_response(users_inner(&state, &headers, form).await)
}

async fn users_inner(state: &AppState, headers: &HeaderMap, form: Result<Query<UserQuery>, QueryRejection>) -> AppResult {
    let user = match require_admin(state, headers).await? {
        AdminAccess::Allowed(user) => user,
        AdminAccess::Denied(response) => return Ok(response),
    };
    let Query(mut form) = form.map_err(|_| AppError::BadRequest("Parametri di ricerca utenti non validi.".into()))?;
    form.validate()?;
    // Count and page use the same read snapshot.
    let mut tx = state.database.begin().await?;
    let total: i64 = sqlx::query_scalar(COUNT_SQL)
        .bind(&form.q).bind(&form.role).fetch_one(&mut *tx).await?;
    let offset = i64::from(form.page - 1) * PAGE_SIZE;
    if form.page > 1 && offset >= total {
        return Err(AppError::NotFound("Pagina dei risultati non disponibile.".into()));
    }
    let entries = sqlx::query_as::<_, UserEntry>(USERS_SQL)
        .bind(&form.q).bind(&form.role).bind(&form.sort).bind(&form.direction)
        .bind(PAGE_SIZE).bind(offset)
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;

    let previous_url = (form.page > 1)
        .then(|| form.url(&form.sort, &form.direction, form.page - 1));
    let next_url = (offset + PAGE_SIZE < total && form.page < u32::MAX)
        .then(|| form.url(&form.sort, &form.direction, form.page + 1));
    let mut context = context(&user);
    context.insert("users", &entries);
    context.insert("columns", &form.columns());
    context.insert("q", &form.q);
    context.insert("role_filter", &form.role);
    context.insert("sort", &form.sort);
    context.insert("direction", &form.direction);
    context.insert("total", &total);
    context.insert("first_result", &(offset + 1));
    context.insert("last_result", &(offset + entries.len() as i64));
    context.insert("previous_url", &previous_url);
    context.insert("next_url", &next_url);
    render_template(&state.tera, "admin_users.html", context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_sort_keys_are_allowed() {
        for (sort, _) in COLUMNS {
            for direction in ["asc", "desc"] {
                let mut form = UserQuery { sort: sort.into(), direction: direction.into(), ..Default::default() };
                assert!(form.validate().is_ok());
            }
        }
        let mut form = UserQuery { sort: "u.password_hash".into(), ..Default::default() };
        assert!(form.validate().is_err());
        let mut form = UserQuery { direction: "desc; DROP TABLE users".into(), ..Default::default() };
        assert!(form.validate().is_err());
        let mut form = UserQuery { page: 0, ..Default::default() };
        assert!(form.validate().is_err());
    }
}
