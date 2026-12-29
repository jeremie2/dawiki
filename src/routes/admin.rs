//! Administrator-only service pages and read-only user directory.
use std::sync::Arc;

use axum::{
    extract::{rejection::QueryRejection, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use tera::Context;

use crate::{app_state::AppState, error::AppError, page_path::encoded_page_url};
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
    SELECT nickname, role, created_at, last_login_at, contributions, last_contribution, id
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
    id: i64,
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

// Fetch only the account metadata and revision summaries, never password
// hashes, session tokens or full copies of the edited Markdown.
const ACCOUNT_SQL: &str = "
    SELECT u.id, u.nickname, u.email, u.role, u.created_at, u.last_login_at,
           (SELECT COUNT(*) FROM page_revisions r WHERE r.author_id = u.id) AS contributions,
           (SELECT MAX(r.created_at) FROM page_revisions r WHERE r.author_id = u.id) AS last_contribution
    FROM users u WHERE u.id = ?1";

const ACTIVITY_SQL: &str = "
    SELECT p.path, r.revision_number, r.created_at, r.comment, r.revision_kind,
           (SELECT MAX(prev.revision_number) FROM page_revisions prev
            WHERE prev.page_id = r.page_id AND prev.revision_number < r.revision_number) AS previous_revision
    FROM page_revisions r JOIN pages p ON p.id = r.page_id
    WHERE r.author_id = ?1
    ORDER BY r.created_at DESC, r.id DESC
    LIMIT ?2 OFFSET ?3";

#[derive(sqlx::FromRow, Serialize)]
struct AccountDetail {
    id: i64,
    nickname: String,
    email: String,
    role: String,
    created_at: String,
    last_login_at: Option<String>,
    contributions: i64,
    last_contribution: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ActivityRow {
    path: String,
    revision_number: i64,
    created_at: String,
    comment: Option<String>,
    revision_kind: String,
    previous_revision: Option<i64>,
}

#[derive(Serialize)]
struct ActivityEntry {
    path: String,
    page_url: String,
    revision_number: i64,
    created_at: String,
    comment: Option<String>,
    kind: &'static str,
    revision_url: String,
    diff_url: Option<String>,
}

impl From<ActivityRow> for ActivityEntry {
    fn from(row: ActivityRow) -> Self {
        // Resolve via the current canonical path of the stable page ID,
        // including Unicode paths and pages renamed since the contribution.
        let page_url = encoded_page_url(&row.path);
        let revision_url = format!("/~revisione/{}{page_url}", row.revision_number);
        let diff_url = row.previous_revision.map(|old| {
            format!("/~diff{page_url}?old={old}&new={}", row.revision_number)
        });
        let kind = match row.revision_kind.as_str() {
            "content" if row.revision_number == 1 => "Creazione pagina",
            "content" => "Modifica contenuto",
            "attachment" => "Allegati",
            "trash" => "Pagina cestinata",
            "restore" => "Pagina ripristinata dal cestino",
            "rename" => "Pagina rinominata",
            _ => "Altra revisione",
        };
        Self {
            path: row.path, page_url, revision_number: row.revision_number,
            created_at: row.created_at, comment: row.comment, kind, revision_url, diff_url,
        }
    }
}

#[derive(Deserialize)]
pub struct ActivityQuery {
    #[serde(default = "first_page")]
    page: u32,
}

fn first_page() -> u32 { 1 }

pub async fn user_detail(
    State(state): State<Arc<AppState>>, Path(id): Path<i64>, headers: HeaderMap,
    form: Result<Query<ActivityQuery>, QueryRejection>,
) -> Response {
    private_response(user_detail_inner(&state, &headers, id, form).await)
}

async fn user_detail_inner(
    state: &AppState, headers: &HeaderMap, id: i64,
    form: Result<Query<ActivityQuery>, QueryRejection>,
) -> AppResult {
    let user = match require_admin(state, headers).await? {
        AdminAccess::Allowed(user) => user,
        AdminAccess::Denied(response) => return Ok(response),
    };
    let Query(form) = form.map_err(|_| AppError::BadRequest("Pagina delle attività non valida.".into()))?;
    if form.page == 0 {
        return Err(AppError::BadRequest("Pagina delle attività non valida.".into()));
    }
    // Same read snapshot for the account summary and revision list.
    let mut tx = state.database.begin().await?;
    let account = sqlx::query_as::<_, AccountDetail>(ACCOUNT_SQL)
        .bind(id).fetch_optional(&mut *tx).await?
        .ok_or_else(|| AppError::NotFound("Utente non trovato.".into()))?;
    let offset = i64::from(form.page - 1) * PAGE_SIZE;
    if form.page > 1 && offset >= account.contributions {
        return Err(AppError::NotFound("Pagina delle attività non disponibile.".into()));
    }
    let rows = sqlx::query_as::<_, ActivityRow>(ACTIVITY_SQL)
        .bind(id).bind(PAGE_SIZE).bind(offset).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let activities: Vec<ActivityEntry> = rows.into_iter().map(ActivityEntry::from).collect();

    let page_url = |page: u32| format!("{USERS_PATH}/{id}?page={page}");
    let previous_url = (form.page > 1).then(|| page_url(form.page - 1));
    let next_url = (offset + PAGE_SIZE < account.contributions && form.page < u32::MAX)
        .then(|| page_url(form.page + 1));
    let mut context = context(&user);
    context.insert("account", &account);
    context.insert("activities", &activities);
    context.insert("first_result", &(offset + 1));
    context.insert("last_result", &(offset + activities.len() as i64));
    context.insert("previous_url", &previous_url);
    context.insert("next_url", &next_url);
    render_template(&state.tera, "admin_user_detail.html", context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_links_use_canonical_encoded_path_and_actual_predecessor() {
        let row = ActivityRow {
            path: "Guide/Unità".into(), revision_number: 4,
            created_at: "2026-12-29 12:00:00".into(), comment: None,
            revision_kind: "attachment".into(), previous_revision: Some(2),
        };
        let activity = ActivityEntry::from(row);
        assert_eq!(activity.page_url, "/Guide/Unit%C3%A0");
        assert_eq!(activity.revision_url, "/~revisione/4/Guide/Unit%C3%A0");
        assert_eq!(activity.diff_url.as_deref(), Some("/~diff/Guide/Unit%C3%A0?old=2&new=4"));
        assert_eq!(activity.kind, "Allegati");
        let first = ActivityEntry::from(ActivityRow {
            path: "Guide".into(), revision_number: 1, created_at: String::new(),
            comment: None, revision_kind: "content".into(), previous_revision: None,
        });
        assert!(first.diff_url.is_none());
        assert_eq!(first.kind, "Creazione pagina");
    }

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
