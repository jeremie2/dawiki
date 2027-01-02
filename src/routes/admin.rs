//! Administrator-only user directory, role changes, sanctions and administrative log.
use std::{collections::HashSet, sync::Arc};

use axum::{
    extract::{rejection::{FormRejection, QueryRejection, RawFormRejection}, Form, Path, Query, RawForm, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use tera::Context;

use crate::{app_state::AppState, error::AppError, moderation, page_path::encoded_page_url};
use super::{
    auth::{admin_live_session, admin_role_form_token, current_user, maintenance_form_token, moderation_form_token, site_moderation_form_token, trust_form_token, CurrentUser, UserRole},
    pages::{insert_navigation_context, render_template, render_with_site, AppResult},
    redirects::no_store,
};

const USERS_PATH: &str = "/~admin/utenti";
const SITE_PATH: &str = "/~admin/moderazione";
const MAINTENANCE_PATH: &str = "/~admin/manutenzione";
const TRUST_PATH: &str = "/~admin/utenti/fiducia";
const LOG_PATH: &str = "/~admin/registro";
const PAGE_SIZE: i64 = 50;
const COUNT_SQL: &str = "
    SELECT COUNT(*) FROM users u JOIN user_moderation_policy p ON p.user_id=u.id
    WHERE instr(lower(u.nickname), lower(?1)) > 0
      AND (?2 = '' OR u.role = ?2)
      AND (?3 = '' OR CAST(p.is_trusted AS TEXT) = ?3)
      AND (?4 = '' OR p.effective_state = ?4)";

// SQLx requires static SQL. Bind the chosen sort key and direction;
// numeric values remain numeric and only text uses NOCASE collation.
const USERS_SQL: &str = "
    WITH entries AS (
        SELECT u.id, u.nickname, u.role, u.created_at, u.last_login_at,
               p.is_trusted, p.effective_state, u.moderation_version,
               (SELECT COUNT(*) FROM page_revisions r WHERE r.author_id = u.id) AS contributions,
               (SELECT MAX(r.created_at) FROM page_revisions r WHERE r.author_id = u.id) AS last_contribution
        FROM users u JOIN user_moderation_policy p ON p.user_id=u.id
        WHERE instr(lower(u.nickname), lower(?1)) > 0
          AND (?2 = '' OR u.role = ?2)
          AND (?7 = '' OR CAST(p.is_trusted AS TEXT) = ?7)
          AND (?8 = '' OR p.effective_state = ?8)
    ), sortable AS (
        SELECT *, CASE ?3
            WHEN 'nickname' THEN nickname
            WHEN 'role' THEN CASE role WHEN 'user' THEN 0 WHEN 'staff' THEN 1 ELSE 2 END
            WHEN 'trust' THEN is_trusted
            WHEN 'status' THEN CASE effective_state WHEN 'active' THEN 0 WHEN 'suspended' THEN 1 ELSE 2 END
            WHEN 'created' THEN created_at
            WHEN 'login' THEN last_login_at
            WHEN 'activity' THEN last_contribution
            WHEN 'count' THEN contributions
        END AS sort_value
        FROM entries
    )
    SELECT nickname, role, created_at, last_login_at, contributions, last_contribution, id,
           is_trusted, effective_state, moderation_version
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
    render_template(state, "admin_dashboard.html", context(&user)).await
}

#[derive(Deserialize)]
#[serde(default)]
pub struct UserQuery {
    q: String,
    role: String,
    trust: String,
    status: String,
    sort: String,
    direction: String,
    page: u32,
}

impl Default for UserQuery {
    fn default() -> Self {
        Self {
            q: String::new(), role: String::new(), trust: String::new(), status: String::new(), sort: "nickname".into(),
            direction: "asc".into(), page: 1,
        }
    }
}

const COLUMNS: [(&str, &str); 8] = [
    ("nickname", "Nickname"),
    ("role", "Ruolo"),
    ("trust", "Fidato"),
    ("status", "Stato"),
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
            || !matches!(self.trust.as_str(), "" | "0" | "1")
            || !matches!(self.status.as_str(), "" | "active" | "suspended" | "blocked")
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
            .append_pair("trust", &self.trust)
            .append_pair("status", &self.status)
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
    is_trusted: bool,
    effective_state: String,
    moderation_version: i64,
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
        .bind(&form.q).bind(&form.role).bind(&form.trust).bind(&form.status).fetch_one(&mut *tx).await?;
    let offset = i64::from(form.page - 1) * PAGE_SIZE;
    if form.page > 1 && offset >= total {
        return Err(AppError::NotFound("Pagina dei risultati non disponibile.".into()));
    }
    let entries = sqlx::query_as::<_, UserEntry>(USERS_SQL)
        .bind(&form.q).bind(&form.role).bind(&form.sort).bind(&form.direction)
        .bind(PAGE_SIZE).bind(offset).bind(&form.trust).bind(&form.status)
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
    context.insert("trust_filter", &form.trust);
    context.insert("status_filter", &form.status);
    let csrf = trust_form_token(headers)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    context.insert("trust_csrf", &csrf);
    context.insert("trust_bulk_url", &form.url(&form.sort, &form.direction, 1)
        .replacen(USERS_PATH, TRUST_PATH, 1));
    context.insert("can_select", &entries.iter().any(|entry| entry.role != "admin"));
    context.insert("sort", &form.sort);
    context.insert("direction", &form.direction);
    context.insert("total", &total);
    context.insert("first_result", &(offset + 1));
    context.insert("last_result", &(offset + entries.len() as i64));
    context.insert("previous_url", &previous_url);
    context.insert("next_url", &next_url);
    render_template(state, "admin_users.html", context).await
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
    // Re-check the exact admin session inside the snapshot that contains
    // potentially hidden revision comments / administrative reasons.
    if !admin_live_session(&mut tx, headers, user.id).await? {
        return Ok((StatusCode::FORBIDDEN, "Operazione riservata agli amministratori.").into_response());
    }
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
        let trust_csrf = trust_form_token(headers)
            .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
        context.insert("trust_csrf", &trust_csrf);
    }
    context.insert("account", &account);
    context.insert("moderation", &policy);
    context.insert("activities", &activities);
    context.insert("first_result", &(offset + 1));
    context.insert("last_result", &(offset + activities.len() as i64));
    context.insert("previous_url", &previous_url);
    context.insert("next_url", &next_url);
    render_template(state, "admin_user_detail.html", context).await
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

pub(super) fn normalize_reason(reason: &str) -> Result<Option<&str>, AppError> {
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
    sqlx::query(RELEASE_EXCLUDED_LOCKS_SQL).bind(id).execute(&mut *tx).await?;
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

// Trust is independent of roles and individual sanctions. The same version
// also invalidates a sanction form opened before a trust change.
const TARGET_TRUST_SQL: &str = "SELECT role,is_trusted,moderation_version FROM users WHERE id=?";
const UPDATE_TRUST_SQL: &str = "
    UPDATE users SET is_trusted=?1,moderation_version=moderation_version+1
    WHERE id=?2 AND moderation_version=?3 AND id<>?4 AND role IN ('user','staff')
      AND is_trusted<>?1 AND ?1 IN (0,1)";
const INSERT_TRUST_LOG_SQL: &str = "
    INSERT INTO admin_trust_changes(actor_id,target_id,old_trusted,new_trusted,reason)
    VALUES(?,?,?,?,?)";
const RELEASE_EXCLUDED_LOCKS_SQL: &str = "
    DELETE FROM page_edit_locks WHERE user_id=?1
      AND NOT EXISTS(SELECT 1 FROM user_moderation_policy WHERE user_id=?1 AND can_contribute=1)";

struct TrustForm {
    selected: Vec<(i64, i64)>,
    new_trusted: bool,
    detail: bool,
    csrf: String,
    reason: String,
}

fn invalid_trust_form() -> AppError {
    AppError::BadRequest("Modulo di fiducia non valido. Seleziona da 1 a 50 utenti.".into())
}

fn parse_trust_form(bytes: &[u8]) -> Result<TrustForm, AppError> {
    let (mut csrf, mut new_trusted, mut detail, mut reason) = (None, None, None, None);
    let mut selected = Vec::new();
    let mut seen = HashSet::new();
    for (key, value) in url::form_urlencoded::parse(bytes) {
        match key.as_ref() {
            "csrf" if csrf.is_none() => csrf = Some(value.into_owned()),
            "new_trusted" if new_trusted.is_none() => new_trusted = Some(match value.as_ref() {
                "1" => true, "0" => false, _ => return Err(invalid_trust_form()),
            }),
            "view" if detail.is_none() => detail = Some(match value.as_ref() {
                "detail" => true, "list" => false, _ => return Err(invalid_trust_form()),
            }),
            "reason" if reason.is_none() => reason = Some(value.into_owned()),
            "selected" => {
                let (id, version) = value.split_once(':').ok_or_else(invalid_trust_form)?;
                let id: i64 = id.parse().map_err(|_| invalid_trust_form())?;
                let version: i64 = version.parse().map_err(|_| invalid_trust_form())?;
                if id <= 0 || version < 0 || selected.len() >= PAGE_SIZE as usize || !seen.insert(id) {
                    return Err(invalid_trust_form());
                }
                selected.push((id, version));
            }
            _ => return Err(invalid_trust_form()),
        }
    }
    let detail = detail.ok_or_else(invalid_trust_form)?;
    if selected.is_empty() || (detail && selected.len() != 1) {
        return Err(invalid_trust_form());
    }
    Ok(TrustForm {
        selected, detail, new_trusted: new_trusted.ok_or_else(invalid_trust_form)?,
        csrf: csrf.ok_or_else(invalid_trust_form)?, reason: reason.unwrap_or_default(),
    })
}

fn forbidden_trust() -> Response {
    (StatusCode::FORBIDDEN, "Modifica della fiducia non consentita.").into_response()
}

fn stale_trust() -> Response {
    (StatusCode::CONFLICT, "La selezione non è più aggiornata o non comporta modifiche. Riapri la pagina.").into_response()
}

pub async fn change_trust(
    State(state): State<Arc<AppState>>, headers: HeaderMap,
    query: Result<Query<UserQuery>, QueryRejection>, form: Result<RawForm, RawFormRejection>,
) -> Response {
    private_response(change_trust_inner(&state, &headers, query, form).await)
}

async fn change_trust_inner(
    state: &AppState, headers: &HeaderMap,
    query: Result<Query<UserQuery>, QueryRejection>, form: Result<RawForm, RawFormRejection>,
) -> AppResult {
    let Some(actor) = current_user(state, headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if actor.role != UserRole::Admin { return Ok(forbidden_trust()); }
    let RawForm(bytes) = form.map_err(|_| invalid_trust_form())?;
    let form = parse_trust_form(&bytes)?;
    if trust_form_token(headers).as_deref() != Some(form.csrf.as_str()) {
        return Ok(forbidden_trust());
    }
    let Query(mut query) = query.map_err(|_| invalid_trust_form())?;
    query.validate()?;
    let reason = normalize_reason(&form.reason)?;

    // One atomic transaction for the entire batch, including each audit row.
    // A stale or forbidden account anywhere in the selection rolls it all back.
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !admin_live_session(&mut tx, headers, actor.id).await? {
        return Ok(forbidden_trust());
    }
    let mut changed = 0;
    for &(id, expected_version) in &form.selected {
        let (role, trusted, version): (String, bool, i64) = sqlx::query_as(TARGET_TRUST_SQL)
            .bind(id).fetch_optional(&mut *tx).await?
            .ok_or_else(|| AppError::NotFound("Utente non trovato.".into()))?;
        if id == actor.id || !matches!(role.as_str(), "user" | "staff") {
            return Ok(forbidden_trust());
        }
        if version != expected_version { return Ok(stale_trust()); }
        if trusted == form.new_trusted { continue; }
        let rows = sqlx::query(UPDATE_TRUST_SQL)
            .bind(form.new_trusted).bind(id).bind(version).bind(actor.id)
            .execute(&mut *tx).await?.rows_affected();
        if rows != 1 { return Ok(stale_trust()); }
        sqlx::query(INSERT_TRUST_LOG_SQL)
            .bind(actor.id).bind(id).bind(trusted).bind(form.new_trusted).bind(reason)
            .execute(&mut *tx).await?;
        if !form.new_trusted {
            sqlx::query(RELEASE_EXCLUDED_LOCKS_SQL).bind(id).execute(&mut *tx).await?;
        }
        changed += 1;
    }
    if changed == 0 { return Ok(stale_trust()); }
    tx.commit().await?;
    let destination = if form.detail {
        format!("{USERS_PATH}/{}", form.selected[0].0)
    } else {
        query.url(&query.sort, &query.direction, 1)
    };
    Ok(Redirect::to(&destination).into_response())
}

const UPDATE_SITE_SQL: &str = "
    UPDATE wiki_moderation_settings
    SET emergency_level=?1,public_registration_enabled=?2,public_notice=?3,version=version+1
    WHERE id=1 AND version=?4 AND (?1<>emergency_level OR ?2<>public_registration_enabled OR ?3<>public_notice)";
const INSERT_SITE_LOG_SQL: &str = "
    INSERT INTO admin_site_moderation_changes
        (actor_id,old_level,new_level,old_registration,new_registration,old_notice,new_notice,reason)
    VALUES(?,?,?,?,?,?,?,?)";
const RELEASE_ALL_EXCLUDED_LOCKS_SQL: &str = "
    DELETE FROM page_edit_locks
    WHERE NOT EXISTS (SELECT 1 FROM user_moderation_policy p
                      WHERE p.user_id=page_edit_locks.user_id AND p.can_contribute=1)";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteModerationForm {
    expected_version: i64,
    emergency_level: i64,
    registration: i64,
    #[serde(default)]
    public_notice: String,
    #[serde(default)]
    reason: String,
    csrf: String,
}

fn normalize_public_notice(notice: &str) -> Result<&str, AppError> {
    let notice = notice.trim();
    if notice.encode_utf16().count() > 500
        || notice.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(AppError::BadRequest("L'avviso deve essere su una sola riga e non superare 500 caratteri.".into()));
    }
    Ok(notice)
}

pub async fn site_moderation(
    State(state): State<Arc<AppState>>, headers: HeaderMap,
) -> Response {
    private_response(site_moderation_inner(&state, &headers).await)
}

async fn site_moderation_inner(state: &AppState, headers: &HeaderMap) -> AppResult {
    let user = match require_admin(state, headers).await? {
        AdminAccess::Allowed(user) => user,
        AdminAccess::Denied(response) => return Ok(response),
    };
    let mut connection = state.database.acquire().await?;
    let settings = moderation::site_settings(&mut connection).await?;
    drop(connection);
    let csrf = site_moderation_form_token(headers, settings.version)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let mut context = context(&user);
    context.insert("settings", &settings);
    context.insert("csrf", &csrf);
    render_with_site(state, "admin_site_moderation.html", context, &settings)
}

fn forbidden_site_moderation() -> Response {
    (StatusCode::FORBIDDEN, "Modifica delle impostazioni di moderazione non consentita.").into_response()
}

pub async fn change_site_moderation(
    State(state): State<Arc<AppState>>, headers: HeaderMap,
    form: Result<Form<SiteModerationForm>, FormRejection>,
) -> Response {
    private_response(change_site_moderation_inner(&state, &headers, form).await)
}

async fn change_site_moderation_inner(
    state: &AppState, headers: &HeaderMap, form: Result<Form<SiteModerationForm>, FormRejection>,
) -> AppResult {
    let Some(actor) = current_user(state, headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if actor.role != UserRole::Admin { return Ok(forbidden_site_moderation()); }
    let Form(form) = form.map_err(|_| AppError::BadRequest("Modulo di moderazione del wiki non valido.".into()))?;
    if form.expected_version < 0 ||
        site_moderation_form_token(headers, form.expected_version).as_deref() != Some(form.csrf.as_str())
    {
        return Ok(forbidden_site_moderation());
    }
    if !(0..=3).contains(&form.emergency_level) || !matches!(form.registration, 0 | 1) {
        return Err(AppError::BadRequest("Modalità di emergenza o preferenza di registrazione non valida.".into()));
    }
    let notice = normalize_public_notice(&form.public_notice)?;
    let reason = normalize_reason(&form.reason)?;
    let registration_enabled = form.registration == 1;
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !admin_live_session(&mut tx, headers, actor.id).await? {
        return Ok(forbidden_site_moderation());
    }
    let current = moderation::site_settings(&mut tx).await?;
    if current.version != form.expected_version {
        return Ok((StatusCode::CONFLICT, "Le impostazioni sono cambiate nel frattempo. Riapri la pagina.").into_response());
    }
    if current.emergency_level == form.emergency_level &&
        current.public_registration_enabled == registration_enabled && current.public_notice == notice
    {
        // A no-op is harmless: no version bump and no audit record.
        tx.rollback().await?;
        return Ok(Redirect::to(SITE_PATH).into_response());
    }
    let updated = sqlx::query(UPDATE_SITE_SQL)
        .bind(form.emergency_level).bind(registration_enabled).bind(notice).bind(form.expected_version)
        .execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Ok((StatusCode::CONFLICT, "Le impostazioni non sono state modificate. Riapri la pagina.").into_response());
    }
    sqlx::query(INSERT_SITE_LOG_SQL)
        .bind(actor.id).bind(current.emergency_level).bind(form.emergency_level)
        .bind(current.public_registration_enabled).bind(registration_enabled)
        .bind(&current.public_notice).bind(notice).bind(reason).execute(&mut *tx).await?;
    // The policy view now reflects the new level within this transaction.
    // In particular, keep leases belonging to users still authorized.
    if current.emergency_level != form.emergency_level {
        sqlx::query(RELEASE_ALL_EXCLUDED_LOCKS_SQL).execute(&mut *tx).await?;
    }
    // Existing sessions remain valid; authorization is read on each request.
    tx.commit().await?;
    Ok(Redirect::to(SITE_PATH).into_response())
}

#[derive(sqlx::FromRow, Serialize)]
struct MaintenanceSettings {
    enabled: bool,
    message: String,
    version: i64,
}

const MAINTENANCE_SETTINGS_SQL: &str = "
    SELECT maintenance_enabled AS enabled,maintenance_message AS message,maintenance_version AS version
    FROM wiki_moderation_settings WHERE id=1";
const UPDATE_MAINTENANCE_SQL: &str = "
    UPDATE wiki_moderation_settings
    SET maintenance_enabled=?1,maintenance_message=?2,maintenance_version=maintenance_version+1
    WHERE id=1 AND maintenance_version=?3
          AND (?1<>maintenance_enabled OR ?2<>maintenance_message)";
const INSERT_MAINTENANCE_LOG_SQL: &str = "
    INSERT INTO admin_maintenance_changes(actor_id,old_enabled,new_enabled,old_message,new_message,reason)
    VALUES(?,?,?,?,?,?)";

async fn maintenance_settings(connection: &mut sqlx::SqliteConnection) -> Result<MaintenanceSettings, sqlx::Error> {
    sqlx::query_as::<_, MaintenanceSettings>(MAINTENANCE_SETTINGS_SQL).fetch_one(connection).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceForm {
    expected_version: i64,
    enabled: i64,
    message: String,
    #[serde(default)]
    reason: String,
    csrf: String,
}

fn normalize_maintenance_message(message: &str) -> Result<String, AppError> {
    // HTML textarea submissions use CRLF; store one canonical newline.
    let normalized = message.replace("\r\n", "\n").replace('\r', "\n");
    let message = normalized.trim();
    if message.is_empty() || message.encode_utf16().count() > 2000
        || message.chars().any(|c| (c.is_control() && !matches!(c, '\n' | '\t')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(AppError::BadRequest("Il messaggio di manutenzione deve contenere da 1 a 2000 caratteri di testo semplice.".into()));
    }
    Ok(message.to_owned())
}

pub async fn maintenance(
    State(state): State<Arc<AppState>>, headers: HeaderMap,
) -> Response {
    private_response(maintenance_inner(&state, &headers).await)
}

async fn maintenance_inner(state: &AppState, headers: &HeaderMap) -> AppResult {
    let user = match require_admin(state, headers).await? {
        AdminAccess::Allowed(user) => user,
        AdminAccess::Denied(response) => return Ok(response),
    };
    let mut tx = state.database.begin().await?;
    let settings = maintenance_settings(&mut tx).await?;
    let site = moderation::site_settings(&mut tx).await?;
    tx.commit().await?;
    let csrf = maintenance_form_token(headers, settings.version)
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?;
    let mut context = context(&user);
    context.insert("settings", &settings);
    context.insert("csrf", &csrf);
    render_with_site(state, "admin_maintenance.html", context, &site)
}

fn forbidden_maintenance() -> Response {
    (StatusCode::FORBIDDEN, "Modifica delle impostazioni di manutenzione non consentita.").into_response()
}

pub async fn change_maintenance(
    State(state): State<Arc<AppState>>, headers: HeaderMap,
    form: Result<Form<MaintenanceForm>, FormRejection>,
) -> Response {
    private_response(change_maintenance_inner(&state, &headers, form).await)
}

async fn change_maintenance_inner(
    state: &AppState, headers: &HeaderMap, form: Result<Form<MaintenanceForm>, FormRejection>,
) -> AppResult {
    let Some(actor) = current_user(state, headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if actor.role != UserRole::Admin { return Ok(forbidden_maintenance()); }
    let Form(form) = form.map_err(|_| AppError::BadRequest("Modulo di manutenzione non valido.".into()))?;
    if form.expected_version < 0 ||
        maintenance_form_token(headers, form.expected_version).as_deref() != Some(form.csrf.as_str())
    {
        return Ok(forbidden_maintenance());
    }
    if !matches!(form.enabled, 0 | 1) {
        return Err(AppError::BadRequest("Stato di manutenzione non valido.".into()));
    }
    let enabled = form.enabled == 1;
    let message = normalize_maintenance_message(&form.message)?;
    let reason = normalize_reason(&form.reason)?;
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !admin_live_session(&mut tx, headers, actor.id).await? {
        return Ok(forbidden_maintenance());
    }
    let current = maintenance_settings(&mut tx).await?;
    if current.version != form.expected_version {
        return Ok((StatusCode::CONFLICT, "Le impostazioni sono cambiate nel frattempo. Riapri la pagina.").into_response());
    }
    if current.enabled == enabled && current.message == message {
        tx.rollback().await?;
        return Ok(Redirect::to(MAINTENANCE_PATH).into_response());
    }
    let updated = sqlx::query(UPDATE_MAINTENANCE_SQL)
        .bind(enabled).bind(&message).bind(form.expected_version)
        .execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Ok((StatusCode::CONFLICT, "Le impostazioni non sono state modificate. Riapri la pagina.").into_response());
    }
    // The trigger from Step 1 already freed the excluded edit locks after
    // activation. The setting, lock release and audit must commit together.
    sqlx::query(INSERT_MAINTENANCE_LOG_SQL)
        .bind(actor.id).bind(current.enabled).bind(enabled)
        .bind(&current.message).bind(&message).bind(reason).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(MAINTENANCE_PATH).into_response())
}

const LOG_COUNT_SQL: &str = "
    SELECT (SELECT COUNT(*) FROM admin_role_changes) + (SELECT COUNT(*) FROM admin_moderation_changes)
         + (SELECT COUNT(*) FROM admin_trust_changes)
         + (SELECT COUNT(*) FROM admin_site_moderation_changes)
         + (SELECT COUNT(*) FROM admin_maintenance_changes)
         + (SELECT COUNT(*) FROM page_protection_changes)
         + (SELECT COUNT(*) FROM page_visibility_changes)";
const LOG_SQL: &str = "
    WITH events AS (
        SELECT id,actor_id,target_id,old_role,new_role,reason,created_at,
               'role' AS kind,NULL AS old_state,NULL AS old_suspended_until,NULL AS new_state,
               NULL AS new_suspended_until,NULL AS old_trusted,NULL AS new_trusted,
               NULL AS old_level,NULL AS new_level,NULL AS old_registration,NULL AS new_registration,
               NULL AS old_notice,NULL AS new_notice,
               NULL AS old_enabled,NULL AS new_enabled,NULL AS old_message,NULL AS new_message,
               NULL AS event_page_id,NULL AS event_page_path,NULL AS old_page_flag,NULL AS new_page_flag
        FROM admin_role_changes
        UNION ALL
        SELECT id,actor_id,target_id,NULL,NULL,reason,created_at,
               'moderation',old_state,old_suspended_until,new_state,new_suspended_until,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL
        FROM admin_moderation_changes
        UNION ALL
        SELECT id,actor_id,target_id,NULL,NULL,reason,created_at,
               'trust',NULL,NULL,NULL,NULL,old_trusted,new_trusted,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL
        FROM admin_trust_changes
        UNION ALL
        SELECT id,actor_id,NULL,NULL,NULL,reason,created_at,
               'site',NULL,NULL,NULL,NULL,NULL,NULL,old_level,new_level,old_registration,new_registration,old_notice,new_notice,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL
        FROM admin_site_moderation_changes
        UNION ALL
        SELECT id,actor_id,NULL,NULL,NULL,reason,created_at,
               'maintenance',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,old_enabled,new_enabled,old_message,new_message,NULL,NULL,NULL,NULL
        FROM admin_maintenance_changes
        UNION ALL
        SELECT id,actor_id,NULL,NULL,NULL,reason,created_at,
               'protection',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,page_id,page_path,old_protected,new_protected
        FROM page_protection_changes
        UNION ALL
        SELECT id,actor_id,NULL,NULL,NULL,reason,created_at,
               'visibility',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,page_id,page_path,old_hidden,new_hidden
        FROM page_visibility_changes
    )
    SELECT l.actor_id, a.nickname AS actor, l.target_id, t.nickname AS target,
           l.old_role, l.new_role, l.reason, l.created_at, l.kind,
           l.old_state,l.old_suspended_until,l.new_state,l.new_suspended_until,l.old_trusted,l.new_trusted,
           l.old_level,l.new_level,l.old_registration,l.new_registration,l.old_notice,l.new_notice,
           l.old_enabled,l.new_enabled,l.old_message,l.new_message,
           l.event_page_id,l.event_page_path,l.old_page_flag,l.new_page_flag
    FROM events l
    JOIN users a ON a.id=l.actor_id LEFT JOIN users t ON t.id=l.target_id
    ORDER BY l.created_at DESC, l.kind, l.id DESC
    LIMIT ?1 OFFSET ?2";

#[derive(sqlx::FromRow, Serialize)]
struct RoleLogEntry {
    actor_id: i64,
    actor: String,
    target_id: Option<i64>,
    target: Option<String>,
    old_role: Option<String>,
    new_role: Option<String>,
    reason: Option<String>,
    created_at: String,
    kind: String,
    old_state: Option<String>,
    old_suspended_until: Option<String>,
    new_state: Option<String>,
    new_suspended_until: Option<String>,
    old_trusted: Option<bool>,
    new_trusted: Option<bool>,
    old_level: Option<i64>,
    new_level: Option<i64>,
    old_registration: Option<bool>,
    new_registration: Option<bool>,
    old_notice: Option<String>,
    new_notice: Option<String>,
    old_enabled: Option<bool>,
    new_enabled: Option<bool>,
    old_message: Option<String>,
    new_message: Option<String>,
    event_page_id: Option<i64>,
    event_page_path: Option<String>,
    old_page_flag: Option<bool>,
    new_page_flag: Option<bool>,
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
    // Re-check the exact admin session inside the snapshot that contains
    // potentially hidden revision comments / administrative reasons.
    if !admin_live_session(&mut tx, headers, user.id).await? {
        return Ok((StatusCode::FORBIDDEN, "Operazione riservata agli amministratori.").into_response());
    }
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
    render_template(state, "admin_role_log.html", context).await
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
    fn public_notice_is_plain_single_line_and_bounded() {
        assert_eq!(normalize_public_notice("  ").unwrap(), "");
        assert_eq!(normalize_public_notice("  Contattaci sul forum  ").unwrap(), "Contattaci sul forum");
        assert!(normalize_public_notice(&"a".repeat(500)).is_ok());
        assert!(normalize_public_notice(&"a".repeat(501)).is_err());
        assert!(normalize_public_notice("prima\ndopo").is_err());
        assert!(normalize_public_notice("prima\u{2028}dopo").is_err());
    }

    #[test]
    fn maintenance_message_is_multiline_bounded_and_canonical() {
        assert_eq!(normalize_maintenance_message("  prima\r\nseconda\rterza  ").unwrap(), "prima\nseconda\nterza");
        assert!(normalize_maintenance_message("  \n ").is_err());
        assert!(normalize_maintenance_message("bad\0text").is_err());
        assert!(normalize_maintenance_message("bad\u{2028}text").is_err());
        assert!(normalize_maintenance_message(&"🦀".repeat(1000)).is_ok());
        assert!(normalize_maintenance_message(&"🦀".repeat(1001)).is_err());
    }

    #[test]
    fn trust_form_is_bounded_and_rejects_ambiguous_selection() {
        let base = "csrf=token&new_trusted=1&view=list";
        let valid = format!("{base}&selected=1%3A0&selected=2%3A7&reason=ok");
        let form = parse_trust_form(valid.as_bytes()).unwrap();
        assert_eq!(form.selected, vec![(1, 0), (2, 7)]);
        assert!(form.new_trusted && !form.detail);
        assert_eq!(form.reason, "ok");
        for suffix in ["", "&selected=0:0", "&selected=1:-1", "&selected=1",
            "&selected=1:0&selected=1:1", "&selected=1:0&csrf=other",
            "&selected=1:0&new_trusted=0", "&selected=1:0&unexpected=x"] {
            assert!(parse_trust_form(format!("{base}{suffix}").as_bytes()).is_err());
        }
        let mut batch = base.to_owned();
        for id in 1..=50 { batch.push_str(&format!("&selected={id}:0")); }
        assert_eq!(parse_trust_form(batch.as_bytes()).unwrap().selected.len(), 50);
        batch.push_str("&selected=51:0");
        assert!(parse_trust_form(batch.as_bytes()).is_err());
        assert!(parse_trust_form(b"csrf=x&new_trusted=0&view=detail&selected=1:0").unwrap().detail);
        assert!(parse_trust_form(b"csrf=x&new_trusted=0&view=detail&selected=1:0&selected=2:0").is_err());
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
