//! Request-level maintenance gate. The moderation views independently enforce
//! the same restriction inside existing guarded write transactions.
use std::sync::Arc;

use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Response},
};
use sqlx::SqliteConnection;
use tera::Context;

use crate::{app_state::AppState, error::AppError};
use super::auth::{session_token, token_hash};

#[derive(sqlx::FromRow)]
pub(super) struct MaintenanceAccess {
    pub enabled: bool,
    pub message: String,
    pub admin_session: bool,
}

// Check the gate and the exact presented admin session in one SQL snapshot.
// Missing settings are an error, not permission to serve the wiki.
const ACCESS_SQL: &str = "
    SELECT s.maintenance_enabled AS enabled, s.maintenance_message AS message,
           CASE WHEN s.maintenance_enabled=1 THEN EXISTS(SELECT 1 FROM user_sessions t
                  JOIN user_moderation_policy p ON p.user_id=t.user_id
                  WHERE t.token_hash=? AND t.expires_at>CURRENT_TIMESTAMP
                    AND p.role='admin' AND p.can_login=1) ELSE 0 END AS admin_session
    FROM wiki_moderation_settings s WHERE s.id=1";

pub(super) async fn access(
    connection: &mut SqliteConnection, headers: &HeaderMap,
) -> Result<MaintenanceAccess, sqlx::Error> {
    sqlx::query_as::<_, MaintenanceAccess>(ACCESS_SQL)
        .bind(session_token(headers).map(token_hash))
        .fetch_one(connection).await
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(super) fn unavailable(
    state: &AppState, access: &MaintenanceAccess, show_login: bool, login_error: bool,
) -> Response {
    let mut context = Context::new();
    context.insert("message", &access.message);
    context.insert("show_login", &show_login);
    context.insert("login_error", &login_error);
    let response = match state.tera.render("maintenance.html", &context) {
        Ok(html) => (StatusCode::SERVICE_UNAVAILABLE, Html(html)).into_response(),
        Err(error) => {
            eprintln!("Errore nella pagina di manutenzione: {error}");
            (StatusCode::SERVICE_UNAVAILABLE, "Wiki temporaneamente in manutenzione.").into_response()
        }
    };
    no_store(response)
}

/// Apply to the complete router, including the fallback and static service.
/// The only public recovery path during maintenance is the local login form.
/// That POST still verifies credentials and the current policy under
/// BEGIN IMMEDIATE before issuing an admin session.
pub async fn gate(
    State(state): State<Arc<AppState>>, request: Request, next: Next,
) -> Response {
    let headers = request.headers().clone();
    let snapshot = async {
        let mut connection = state.database.acquire().await?;
        access(&mut connection, &headers).await
    }.await;
    let snapshot = match snapshot {
        Ok(snapshot) => snapshot,
        Err(error) => return no_store(AppError::from(error).into_response()),
    };
    if !snapshot.enabled {
        return next.run(request).await;
    }
    if snapshot.admin_session {
        return no_store(next.run(request).await);
    }
    let is_login = request.uri().path() == "/~login";
    if is_login && request.method() == Method::POST {
        let response = next.run(request).await;
        // The only successful login response is a redirect with a session
        // cookie. Do not expose ordinary login errors or account state here,
        // including malformed form rejections.
        if response.status() == StatusCode::SEE_OTHER && response.headers().contains_key(header::SET_COOKIE) {
            return no_store(response);
        }
        return unavailable(&state, &snapshot, true, true);
    }
    let head = request.method() == Method::HEAD;
    let show_login = is_login && (request.method() == Method::GET || head);
    let mut response = unavailable(&state, &snapshot, show_login, false);
    if head {
        *response.body_mut() = Body::empty();
    }
    response
}
