//! Administrator-only user directory, role changes, sanctions and administrative log.
use std::sync::Arc;

use axum::{
    extract::{rejection::{FormRejection, QueryRejection}, Form, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use tera::Context;

use crate::{app_state::AppState, error::AppError, moderation, page_path::encoded_page_url};
use super::{
    auth::{admin_live_session, admin_role_form_token, current_user, moderation_form_token, CurrentUser, UserRole},
    pages::{insert_navigation_context, render_template, AppResult},
    redirects::no_store,
};

const USERS_PATH: &str = "/~admin/utenti";
const LOG_PATH: &str = "/~admin/registro";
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
    let policy = moderation::account_policy(&mut tx, id).await?
        .ok_or_else(|| AppError::Internal("Politica di moderazione non disponibile.".into()))?;
    let moderation_version: i64 = sqlx::query_scalar("SELECT moderation_version FROM users WHERE id=?")
        .bind(id).fetch_one(&mut *tx).await?;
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
    // Do not offer a mutation form for admin accounts, including oneself.
    if account.id != user.id && matches!(account.role.as_str(), "user" | "staff") {
        let csrf = admin_role_form_token(headers, account.id, &account.role)
            .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
        context.insert("role_csrf", &csrf);
        let sanction_csrf = moderation_form_token(headers, account.id, moderation_version)
            .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
        context.insert("moderation_csrf", &sanction_csrf);
        context.insert("moderation_version", &moderation_version);
    }
    context.insert("account", &account);
    context.insert("moderation", &policy);
    context.insert("activities", &activities);
    context.insert("first_result", &(offset + 1));
    context.insert("last_result", &(offset + activities.len() as i64));
    context.insert("previous_url", &previous_url);
    context.insert("next_url", &next_url);
    render_template(&state.tera, "admin_user_detail.html", context)
}

const TARGET_ROLE_SQL: &str = "SELECT role FROM users WHERE id = ?";
const UPDATE_ROLE_SQL: &str = "
    UPDATE users SET role=?1 WHERE id=?2 AND role=?3 AND id<>?4
        AND role IN ('user','staff') AND ?1 IN ('user','staff') AND role<>?1";
const INSERT_ROLE_LOG_SQL: &str = "
    INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role,reason)
    VALUES(?,?,?,?,?)";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleChangeForm {
    expected_role: String,
    new_role: String,
    csrf: String,
    #[serde(default)]
    reason: String,
}

fn allowed_transition(old: &str, new: &str) -> bool {
    matches!((old, new), ("user", "staff") | ("staff", "user"))
}

fn normalize_reason(reason: &str) -> Result<Option<&str>, AppError> {
    let reason = reason.trim();
    if reason.encode_utf16().count() > 250
        || reason.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(AppError::BadRequest("La motivazione deve essere su una sola riga e non superare 250 caratteri.".into()));
    }
    Ok((!reason.is_empty()).then_some(reason))
}

fn forbidden_role_change() -> Response {
    (StatusCode::FORBIDDEN, "Modifica del ruolo non consentita.").into_response()
}

pub async fn change_role(
    State(state): State<Arc<AppState>>, Path(id): Path<i64>, headers: HeaderMap,
    form: Result<Form<RoleChangeForm>, FormRejection>,
) -> Response {
    private_response(change_role_inner(&state, &headers, id, form).await)
}

async fn change_role_inner(
    state: &AppState, headers: &HeaderMap, id: i64,
    form: Result<Form<RoleChangeForm>, FormRejection>,
) -> AppResult {
    let Some(actor) = current_user(state, headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if actor.role != UserRole::Admin || actor.id == id {
        return Ok(forbidden_role_change());
    }
    let Form(form) = form.map_err(|_| AppError::BadRequest("Modulo di cambio ruolo non valido.".into()))?;
    if !allowed_transition(&form.expected_role, &form.new_role)
        || admin_role_form_token(headers, id, &form.expected_role).as_deref() != Some(form.csrf.as_str())
    {
        return Ok(forbidden_role_change());
    }
    let reason = normalize_reason(&form.reason)?;

    // Serialize role writes and check both the live actor session and the
    // target's current role under the SQLite write guard.
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !admin_live_session(&mut tx, headers, actor.id).await? {
        return Ok(forbidden_role_change());
    }
    let current_role: String = sqlx::query_scalar(TARGET_ROLE_SQL)
        .bind(id).fetch_optional(&mut *tx).await?
        .ok_or_else(|| AppError::NotFound("Utente non trovato.".into()))?;
    if current_role == "admin" {
        return Ok(forbidden_role_change());
    }
    if current_role != form.expected_role {
        return Ok((StatusCode::CONFLICT, "Il ruolo è cambiato nel frattempo. Riapri la scheda utente.").into_response());
    }
    let updated = sqlx::query(UPDATE_ROLE_SQL)
        .bind(&form.new_role).bind(id).bind(&form.expected_role).bind(actor.id)
        .execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Ok((StatusCode::CONFLICT, "Il ruolo non è stato modificato. Riapri la scheda utente.").into_response());
    }
    sqlx::query(INSERT_ROLE_LOG_SQL)
        .bind(actor.id).bind(id).bind(&current_role).bind(&form.new_role).bind(reason)
        .execute(&mut *tx).await?;
    // The change and its log entry either both persist or both roll back.
    tx.commit().await?;
    Ok(Redirect::to(&format!("{USERS_PATH}/{id}")).into_response())
}

// State, audit entry, session revocation and release of edit leases must
// either all commit or all roll back. Old log entries are never rewritten.
const UPDATE_MODERATION_SQL: &str = "
    UPDATE users SET moderation_state=?1,suspended_until=?2,moderation_version=moderation_version+1
    WHERE id=?3 AND moderation_version=?4 AND id<>?5 AND role IN ('user','staff')";
const INSERT_MODERATION_LOG_SQL: &str = "
    INSERT INTO admin_moderation_changes
        (actor_id,target_id,old_state,old_suspended_until,new_state,new_suspended_until,reason)
    VALUES(?,?,?,?,?,?,?)";
const REVOKE_SESSIONS_SQL: &str = "DELETE FROM user_sessions WHERE user_id=?";
const RELEASE_LOCKS_SQL: &str = "DELETE FROM page_edit_locks WHERE user_id=?";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModerationForm {
    expected_version: i64,
    action: String,
    #[serde(default)]
    days: Option<u32>,
    #[serde(default)]
    reason: String,
    csrf: String,
}

fn forbidden_moderation() -> Response {
    (StatusCode::FORBIDDEN, "Provvedimento di moderazione non consentito.").into_response()
}

fn stale_moderation() -> Response {
    (StatusCode::CONFLICT, "Lo stato dell'utente è cambiato o il provvedimento è già applicato. Riapri la scheda utente.").into_response()
}

pub async fn change_moderation(
    State(state): State<Arc<AppState>>, Path(id): Path<i64>, headers: HeaderMap,
    form: Result<Form<ModerationForm>, FormRejection>,
) -> Response {
    private_response(change_moderation_inner(&state, &headers, id, form).await)
}

async fn change_moderation_inner(
    state: &AppState, headers: &HeaderMap, id: i64,
    form: Result<Form<ModerationForm>, FormRejection>,
) -> AppResult {
    let Some(actor) = current_user(state, headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if actor.role != UserRole::Admin || actor.id == id {
        return Ok(forbidden_moderation());
    }
    let Form(form) = form.map_err(|_| AppError::BadRequest("Modulo di moderazione non valido.".into()))?;
    if form.expected_version < 0 ||
        moderation_form_token(headers, id, form.expected_version).as_deref() != Some(form.csrf.as_str())
    {
        return Ok(forbidden_moderation());
    }
    let reason = normalize_reason(&form.reason)?;
    let new_state = match form.action.as_str() {
        "suspend" => "suspended",
        "block" => "blocked",
        "reinstate" => "active",
        _ => return Err(AppError::BadRequest("Provvedimento non valido.".into())),
    };
    let days = if new_state == "suspended" {
        Some(form.days.filter(|d| (1..=365).contains(d))
            .ok_or_else(|| AppError::BadRequest("Durata della sospensione: da 1 a 365 giorni.".into()))?)
    } else { None };

    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !admin_live_session(&mut tx, headers, actor.id).await? {
        return Ok(forbidden_moderation());
    }
    let policy = moderation::account_policy(&mut tx, id).await?
        .ok_or_else(|| AppError::NotFound("Utente non trovato.".into()))?;
    if policy.role == "admin" {
        return Ok(forbidden_moderation());
    }
    let version: i64 = sqlx::query_scalar("SELECT moderation_version FROM users WHERE id=?")
        .bind(id).fetch_one(&mut *tx).await?;
    if version != form.expected_version {
        return Ok(stale_moderation());
    }
    // Compute the canonical UTC deadline with the database clock.
    let new_until: Option<String> = match days {
        Some(days) => Some(sqlx::query_scalar("SELECT datetime('now', ?)")
            .bind(format!("+{days} days")).fetch_one(&mut *tx).await?),
        None => None,
    };
    if (new_state == "active" && policy.effective_state == "active")
        || (new_state == policy.moderation_state && new_until == policy.suspended_until)
    {
        return Ok(stale_moderation());
    }
    let changed = sqlx::query(UPDATE_MODERATION_SQL).bind(new_state).bind(new_until.as_deref())
        .bind(id).bind(version).bind(actor.id).execute(&mut *tx).await?.rows_affected();
    if changed != 1 { return Ok(stale_moderation()); }
    sqlx::query(INSERT_MODERATION_LOG_SQL)
        .bind(actor.id).bind(id).bind(&policy.moderation_state).bind(policy.suspended_until.as_deref())
        .bind(new_state).bind(new_until.as_deref()).bind(reason).execute(&mut *tx).await?;
    if new_state != "active" {
        sqlx::query(REVOKE_SESSIONS_SQL).bind(id).execute(&mut *tx).await?;
        sqlx::query(RELEASE_LOCKS_SQL).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{USERS_PATH}/{id}")).into_response())
}

const LOG_COUNT_SQL: &str = "
    SELECT (SELECT COUNT(*) FROM admin_role_changes) + (SELECT COUNT(*) FROM admin_moderation_changes)";
const LOG_SQL: &str = "
    WITH events AS (
        SELECT id,actor_id,target_id,old_role,new_role,reason,created_at,
               'role' AS kind,NULL AS old_state,NULL AS old_suspended_until,NULL AS new_state,
               NULL AS new_suspended_until
        FROM admin_role_changes
        UNION ALL
        SELECT id,actor_id,target_id,NULL,NULL,reason,created_at,
               'moderation',old_state,old_suspended_until,new_state,new_suspended_until
        FROM admin_moderation_changes
    )
    SELECT l.actor_id, a.nickname AS actor, l.target_id, t.nickname AS target,
           l.old_role, l.new_role, l.reason, l.created_at, l.kind,
           l.old_state,l.old_suspended_until,l.new_state,l.new_suspended_until
    FROM events l
    JOIN users a ON a.id=l.actor_id JOIN users t ON t.id=l.target_id
    ORDER BY l.created_at DESC, l.kind, l.id DESC
    LIMIT ?1 OFFSET ?2";

#[derive(sqlx::FromRow, Serialize)]
struct RoleLogEntry {
    actor_id: i64,
    actor: String,
    target_id: i64,
    target: String,
    old_role: Option<String>,
    new_role: Option<String>,
    reason: Option<String>,
    created_at: String,
    kind: String,
    old_state: Option<String>,
    old_suspended_until: Option<String>,
    new_state: Option<String>,
    new_suspended_until: Option<String>,
}

pub async fn role_log(
    State(state): State<Arc<AppState>>, headers: HeaderMap,
    form: Result<Query<ActivityQuery>, QueryRejection>,
) -> Response {
    private_response(role_log_inner(&state, &headers, form).await)
}

async fn role_log_inner(
    state: &AppState, headers: &HeaderMap, form: Result<Query<ActivityQuery>, QueryRejection>,
) -> AppResult {
    let user = match require_admin(state, headers).await? {
        AdminAccess::Allowed(user) => user,
        AdminAccess::Denied(response) => return Ok(response),
    };
    let Query(form) = form.map_err(|_| AppError::BadRequest("Pagina del registro non valida.".into()))?;
    if form.page == 0 {
        return Err(AppError::BadRequest("Pagina del registro non valida.".into()));
    }
    let mut tx = state.database.begin().await?;
    let total: i64 = sqlx::query_scalar(LOG_COUNT_SQL).fetch_one(&mut *tx).await?;
    let offset = i64::from(form.page - 1) * PAGE_SIZE;
    if form.page > 1 && offset >= total {
        return Err(AppError::NotFound("Pagina del registro non disponibile.".into()));
    }
    let entries = sqlx::query_as::<_, RoleLogEntry>(LOG_SQL)
        .bind(PAGE_SIZE).bind(offset).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let page_url = |page: u32| format!("{LOG_PATH}?page={page}");
    let previous_url = (form.page > 1).then(|| page_url(form.page - 1));
    let next_url = (offset + PAGE_SIZE < total && form.page < u32::MAX)
        .then(|| page_url(form.page + 1));
    let mut context = context(&user);
    context.insert("entries", &entries);
    context.insert("total", &total);
    context.insert("first_result", &(offset + 1));
    context.insert("last_result", &(offset + entries.len() as i64));
    context.insert("previous_url", &previous_url);
    context.insert("next_url", &next_url);
    render_template(&state.tera, "admin_role_log.html", context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_staff_transitions_and_bounded_plain_text_reasons() {
        for old in ["user", "staff", "admin", "invalid"] {
            for new in ["user", "staff", "admin", "invalid"] {
                assert_eq!(allowed_transition(old, new),
                    (old == "user" && new == "staff") || (old == "staff" && new == "user"));
            }
        }
        assert_eq!(normalize_reason("  ").unwrap(), None);
        assert_eq!(normalize_reason("  Prova  ").unwrap(), Some("Prova"));
        assert!(normalize_reason(&"a".repeat(250)).is_ok());
        assert!(normalize_reason(&"a".repeat(251)).is_err());
        assert!(normalize_reason("prima\ndopo").is_err());
        assert!(normalize_reason("prima\u{2028}dopo").is_err());
        assert!(normalize_reason(&"🦀".repeat(126)).is_err());
    }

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
