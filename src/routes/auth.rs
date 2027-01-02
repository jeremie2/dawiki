use std::sync::Arc;

use argon2::{password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString}, Argon2};
use axum::{extract::{Form, State}, http::{header, HeaderMap, HeaderValue, StatusCode}, response::{IntoResponse, Redirect, Response}};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use serde::Deserialize;
use tera::Context;

use crate::{app_state::AppState, error::AppError, moderation::{self, SessionActor}};
use crate::routes::pages::{insert_navigation_context, render_template, render_with_site};

/// Fields submitted by the local registration form.
#[derive(Deserialize)]
pub struct RegistrationForm {
    nickname: String,
    email: String,
    password: String,
}

/// Render the same honest status for a visitor or expired registration form.
async fn registration_response(
    state: &AppState, headers: &HeaderMap, settings: &moderation::SiteSettings,
) -> Result<Response, AppError> {
    if !settings.registration_allowed {
        let mut connection = state.database.acquire().await?;
        let access = super::maintenance::access(&mut connection, headers).await?;
        if access.enabled && !access.admin_session {
            return Ok(super::maintenance::unavailable(state, &access, false, false));
        }
    }
    let mut context = Context::new();
    let user = current_user(state, headers).await?;
    insert_navigation_context(&mut context, user.as_ref());
    let mut response = render_with_site(state, "registration.html", context, settings)?;
    if !settings.registration_allowed { *response.status_mut() = StatusCode::FORBIDDEN; }
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// GET: no registration form when public registration is closed.
pub async fn show_registration(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let mut connection = state.database.acquire().await?;
    let settings = moderation::site_settings(&mut connection).await?;
    drop(connection);
    registration_response(&state, &headers, &settings).await
}

const REGISTER_SQL: &str = "
    INSERT INTO users (nickname,email,password_hash)
    SELECT ?1,?2,?3 FROM site_moderation_policy WHERE registration_allowed=1";

/// Validates a new account and stores an Argon2 password hash.
///
/// SQLite enforces nickname and email uniqueness.
pub async fn register(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<RegistrationForm>,
) -> Result<Response, AppError> {
    // Refuse closed registrations before spending CPU on password hashing.
    let mut connection = state.database.acquire().await?;
    let settings = moderation::site_settings(&mut connection).await?;
    drop(connection);
    if !settings.registration_allowed {
        return registration_response(&state, &headers, &settings).await;
    }
    let nickname = form.nickname.trim();
    let email = form.email.trim();

    if nickname.chars().count() < 3 || nickname.chars().count() > 40
        || !nickname.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(AppError::BadRequest("Il nickname deve contenere da 3 a 40 caratteri: lettere ASCII, numeri, _ o -.".into()));
    }
    if email.len() > 254 || email.len() < 3 || email.contains(char::is_whitespace)
        || email.matches('@').count() != 1
        || !email.split('@').nth(1).is_some_and(|domain| domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')) {
        return Err(AppError::BadRequest("Inserisci un indirizzo email valido.".into()));
    }
    if form.password.len() < 12 || form.password.len() > 1024 {
        return Err(AppError::BadRequest("La password deve contenere almeno 12 caratteri (massimo 1024 byte).".into()));
    }

    let salt = SaltString::generate(&mut OsRng);
    let password_hash = Argon2::default()
        .hash_password(form.password.as_bytes(), &salt)
        .map_err(|error| {
            eprintln!("Errore hashing password: {error}");
            AppError::Internal("Impossibile completare la registrazione.".into())
        })?
        .to_string();

    // Synchronize account creation with closing the gate. A form opened
    // earlier (or a hash calculated concurrently) is not authorization.
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    let settings = moderation::site_settings(&mut tx).await?;
    if !settings.registration_allowed {
        tx.rollback().await?;
        return registration_response(&state, &headers, &settings).await;
    }
    let result = sqlx::query(REGISTER_SQL)
        .bind(nickname)
        .bind(email)
        .bind(password_hash)
        .execute(&mut *tx)
        .await;

    match result {
        Ok(result) if result.rows_affected() == 1 => {
            tx.commit().await?;
            let mut context = Context::new();
            context.insert("nickname", nickname);
            let mut response = render_template(&state, "registration_success.html", context).await?;
            *response.status_mut() = StatusCode::CREATED;
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(response)
        }
        Ok(_) => Err(AppError::Internal("Registrazione non completata.".into())),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            Err(AppError::Conflict("Nickname o indirizzo email già registrato.".into()))
        }
        Err(error) => Err(AppError::from(error)),
    }
}


const SESSION_COOKIE: &str = "dawiki_session";

/// Credentials submitted by the local login form.
#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
}

/// Application permissions, independent of the login provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserRole {
    User,
    Staff,
    Admin,
}

impl UserRole {
    /// Converts a database role into a typed value; rejects unknown roles.
    pub fn from_db(value: &str) -> Result<Self, AppError> {
        match value {
            "user" => Ok(Self::User),
            "staff" => Ok(Self::Staff),
            "admin" => Ok(Self::Admin),
            _ => Err(AppError::Internal("Ruolo utente non riconosciuto.".into())),
        }
    }

    /// Returns the database representation of this role.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Staff => "staff",
            Self::Admin => "admin",
        }
    }
}

/// Identity and role recovered from a valid database session.
pub struct CurrentUser {
    pub id: i64,
    pub nickname: String,
    pub role: UserRole,
    pub can_contribute: bool,
}

/// Hashes a random session token so the database never stores its raw value.
pub(super) fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

/// Extracts a well-formed cookie token without validating the session.
pub(super) fn session_token(headers: &HeaderMap) -> Option<&str> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        (name == SESSION_COOKIE && value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(value)
    })
}

/// Bind a service-layer write to the exact cookie, not an actor ID alone.
pub(super) fn session_actor(headers: &HeaderMap, user_id: i64) -> Result<SessionActor, AppError> {
    session_token(headers).map(|token| SessionActor::new(user_id, token_hash(token)))
        .ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))
}

/// Check under BEGIN IMMEDIATE; combines the live session and global policy.
pub(super) async fn contribution_session(
    connection: &mut sqlx::SqliteConnection, headers: &HeaderMap, user_id: i64,
) -> Result<bool, sqlx::Error> {
    let Some(token) = session_token(headers) else { return Ok(false); };
    SessionActor::new(user_id, token_hash(token)).can_contribute(connection).await
}

pub(super) fn contribution_forbidden() -> Response {
    (StatusCode::FORBIDDEN, "Sessione o permessi di contribuzione non validi.").into_response()
}

/// Token scoped to a sanction form and its displayed version.
pub(super) fn moderation_form_token(headers: &HeaderMap, target_id: i64, version: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("admin-moderation:{target_id}:{version}:{token}")))
}

/// Session-scoped CSRF token for individual and bulk trust changes.
pub(super) fn trust_form_token(headers: &HeaderMap) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("admin-trust:{token}")))
}

/// Session- and version-scoped token for site-wide moderation settings.
pub(super) fn site_moderation_form_token(headers: &HeaderMap, version: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("admin-site-moderation:{version}:{token}")))
}

/// Session- and version-scoped token for maintenance settings.
pub(super) fn maintenance_form_token(headers: &HeaderMap, version: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("admin-maintenance:{version}:{token}")))
}

/// Derives a form token distinct from the stored session hash.
pub fn restore_form_token(headers: &HeaderMap) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("restore:{token}")))
}

/// Derives a CSRF token specific to editor operations.
pub fn edit_form_token(headers: &HeaderMap) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("edit:{token}")))
}

/// Lifecycle form token scoped to the session and stable page identity.
pub fn lifecycle_form_token(headers: &HeaderMap, page_id: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("page-lifecycle:{page_id}:{token}")))
}

/// Protection confirmation is bound to the exact session, page and version.
pub(super) fn protection_form_token(headers: &HeaderMap, page_id: i64, version: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("page-protection:{page_id}:{version}:{token}")))
}

/// Visibility uses its own token scope; protection forms cannot be replayed here.
pub(super) fn visibility_form_token(headers: &HeaderMap, page_id: i64, version: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("page-visibility:{page_id}:{version}:{token}")))
}

/// Separate public CSRF tokens and private snapshot scope for destructive forms.
pub fn page_delete_form_token(headers: &HeaderMap, page_id: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("page-delete:{page_id}:{token}")))
}

pub fn page_delete_scope(headers: &HeaderMap, page_id: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("page-delete-snapshot:{page_id}:{token}")))
}

pub fn archive_form_token(headers: &HeaderMap) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("archive-form:{token}")))
}

pub fn archive_scope(headers: &HeaderMap) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("archive-snapshot:{token}")))
}

/// Separate tokens for rename and redirect management.
pub fn rename_form_token(headers: &HeaderMap, page_id: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("page-rename:{page_id}:{token}")))
}

pub fn redirects_form_token(headers: &HeaderMap) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("page-redirects:{token}")))
}

/// Catalog-management token scoped to the session and identity (zero for create).
pub fn category_form_token(headers: &HeaderMap, id: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("category-catalog:{id}:{token}")))
}

/// Check the same live session and current privileged role again under the write guard.
pub(super) async fn category_staff_session(
    connection: &mut sqlx::SqliteConnection, headers: &HeaderMap, actor: i64,
) -> Result<bool, sqlx::Error> {
    let Some(token) = session_token(headers) else { return Ok(false); };
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users u JOIN user_sessions s ON s.user_id=u.id
         WHERE u.id=? AND s.token_hash=? AND s.expires_at>CURRENT_TIMESTAMP
         AND u.role IN ('staff','admin'))",
    ).bind(actor).bind(token_hash(token)).fetch_one(connection).await
}

/// Role-change token scoped to the session, target account and displayed role.
pub(super) fn admin_role_form_token(headers: &HeaderMap, target_id: i64, old_role: &str) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("admin-role:{target_id}:{old_role}:{token}")))
}

const ADMIN_SESSION_SQL: &str = "
    SELECT EXISTS(SELECT 1 FROM users u JOIN user_sessions s ON s.user_id=u.id
        JOIN user_moderation_policy p ON p.user_id=u.id
        WHERE u.id=? AND s.token_hash=? AND s.expires_at>CURRENT_TIMESTAMP AND u.role='admin' AND p.can_contribute=1)";

/// Re-check authorization under the same write guard as the mutation.
pub(super) async fn admin_live_session(
    connection: &mut sqlx::SqliteConnection, headers: &HeaderMap, actor: i64,
) -> Result<bool, sqlx::Error> {
    let Some(token) = session_token(headers) else { return Ok(false); };
    sqlx::query_scalar(ADMIN_SESSION_SQL)
        .bind(actor).bind(token_hash(token)).fetch_one(connection).await
}

/// Upload tokens are scoped to both the session and the page identity.
pub fn attachment_form_token(headers: &HeaderMap, page_id: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("attachments:{page_id}:{token}")))
}

/// Private scope for replacement fingerprints; unlike CSRF tokens, never
/// returned to the browser. Domain separation from other session derivatives.
pub fn attachment_confirmation_scope(headers: &HeaderMap, page_id: i64) -> Option<String> {
    session_token(headers).map(|token| token_hash(&format!("attachment-confirmation:{page_id}:{token}")))
}

const CURRENT_USER_SQL: &str = "
    SELECT u.id, u.nickname, u.role, p.can_contribute FROM users u
    JOIN user_sessions s ON s.user_id = u.id
    JOIN user_moderation_policy p ON p.user_id=u.id
    WHERE s.token_hash = ? AND s.expires_at > CURRENT_TIMESTAMP AND p.can_login=1";

/// Resolve the exact session on the caller's connection. For protected reads,
/// establish the same SQLite snapshot as the page/metadata queries.
pub(super) async fn current_user_on(
    connection: &mut sqlx::SqliteConnection, headers: &HeaderMap,
) -> Result<Option<CurrentUser>, AppError> {
    let Some(token) = session_token(headers) else {
        return Ok(None);
    };
    let user = sqlx::query_as::<_, (i64, String, String, bool)>(CURRENT_USER_SQL)
        .bind(token_hash(token))
        .fetch_optional(connection)
        .await?;
    user.map(|(id, nickname, role, can_contribute)| {
        Ok(CurrentUser { id, nickname, role: UserRole::from_db(&role)?, can_contribute })
    }).transpose()
}

/// Resolves the session cookie into an identity and its current role.
/// Returns `Ok(None)` when no valid session exists.
pub async fn current_user(state: &AppState, headers: &HeaderMap) -> Result<Option<CurrentUser>, AppError> {
    if session_token(headers).is_none() {
        return Ok(None);
    }
    let mut connection = state.database.acquire().await?;
    current_user_on(&mut connection, headers).await
}

/// Renders the login form with navigation appropriate to the visitor.
pub async fn show_login(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let mut context = Context::new();
    let user = current_user(&state, &headers).await?;
    insert_navigation_context(&mut context, user.as_ref());
    render_template(&state, "login.html", context).await
}

/// Verifies local credentials and creates a database-backed session.
pub async fn login(
    State(state): State<Arc<AppState>>,
    Form(form): Form<LoginForm>,
) -> Result<Response, AppError> {
    if form.email.len() > 254 || form.password.len() > 1024 {
        return Err(AppError::BadRequest("Email o password non corretti.".into()));
    }
    let record = sqlx::query_as::<_, (i64, Option<String>)>(
        "SELECT id, password_hash FROM users WHERE email = ?",
    )
    .bind(form.email.trim())
    .fetch_optional(&state.database)
    .await?;

    let Some((user_id, Some(stored_hash))) = record else {
        return Err(AppError::BadRequest("Email o password non corretti.".into()));
    };
    let parsed = PasswordHash::new(&stored_hash)
        .map_err(|_| AppError::Internal("Hash della password non valido.".into()))?;
    if Argon2::default().verify_password(form.password.as_bytes(), &parsed).is_err() {
        return Err(AppError::BadRequest("Email o password non corretti.".into()));
    }

    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

    // Record a successful login together with the session, not on page views.
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    let Some(policy) = moderation::account_policy(&mut tx, user_id).await? else {
        return Err(AppError::BadRequest("Email o password non corretti.".into()));
    };
    if !policy.can_login {
        // A login admitted just before activation must not create even a
        // non-admin session with valid credentials.
        let access = super::maintenance::access(&mut tx, &HeaderMap::new()).await?;
        if access.enabled {
            tx.rollback().await?;
            return Ok(super::maintenance::unavailable(&state, &access, true, true));
        }
        let message = if policy.effective_state == "suspended" {
            format!("Account sospeso fino al {} (UTC).", policy.suspended_until.as_deref().unwrap_or("—"))
        } else {
            "Account bloccato a tempo indeterminato.".into()
        };
        let mut response = (StatusCode::FORBIDDEN, message).into_response();
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Ok(response);
    }
    sqlx::query(
        "INSERT INTO user_sessions (user_id, token_hash, expires_at)
         VALUES (?, ?, datetime('now', '+7 days'))",
    )
    .bind(user_id)
    .bind(token_hash(&token))
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE users SET last_login_at = CURRENT_TIMESTAMP WHERE id = ?")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let cookie = format!(
        "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=604800"
    );
    let mut response = Redirect::to("/~profilo").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie)
            .map_err(|_| AppError::Internal("Impossibile impostare il cookie.".into()))?,
    );
    Ok(response)
}

/// Shows account settings to the authenticated user.
pub async fn profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok(Redirect::to("/~login").into_response());
    };
    let mut context = Context::new();
    context.insert("nickname", &user.nickname);
    context.insert("user_id", &user.id);
    context.insert("role", user.role.as_str());
    insert_navigation_context(&mut context, Some(&user));
    render_template(&state, "profile.html", context).await
}

/// Revokes the session and expires the browser cookie.
///
/// Logout remains a POST action even when styled as a navigation link.
pub async fn logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Some(token) = session_token(&headers) {
        let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
        let access = super::maintenance::access(&mut tx, &headers).await?;
        if access.enabled && !access.admin_session {
            tx.rollback().await?;
            return Ok(super::maintenance::unavailable(&state, &access, false, false));
        }
        sqlx::query("DELETE FROM user_sessions WHERE token_hash = ?")
            .bind(token_hash(token))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    let mut response = Redirect::to("/~login").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("dawiki_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
    );
    Ok(response)
}
