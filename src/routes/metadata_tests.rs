//! Exercise the real HTTP handlers against an isolated, migrated SQLite database.

use super::{auth, editing, pages};
use crate::{app_state::AppState, edit_locks, error::AppError, page_metadata};
use axum::{
    body::to_bytes,
    extract::{Form, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqlitePoolOptions;
use std::sync::Arc;

async fn fixture() -> Arc<AppState> {
    let database = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await.unwrap();
    sqlx::migrate!().run(&database).await.unwrap();
    sqlx::query(
        "INSERT INTO users (id, nickname, email, role) VALUES
         (1, 'ciao', 'ciao@example.com', 'user'),
         (2, 'bau', 'bau@example.com', 'admin')",
    ).execute(&database).await.unwrap();

    for (id, token) in [(1_i64, "a".repeat(64)), (2, "b".repeat(64))] {
        sqlx::query(
            "INSERT INTO user_sessions (user_id, token_hash, expires_at)
             VALUES (?, ?, datetime('now', '+1 day'))",
        ).bind(id).bind(format!("{:x}", Sha256::digest(token.as_bytes())))
            .execute(&database).await.unwrap();
    }
    Arc::new(AppState {
        database,
        tera: tera::Tera::new("templates/**/*").unwrap(),
    })
}

fn headers(user: i64) -> HeaderMap {
    let token = if user == 1 { "a".repeat(64) } else { "b".repeat(64) };
    let mut headers = HeaderMap::new();
    headers.insert(header::COOKIE, HeaderValue::from_str(&format!("dawiki_session={token}")).unwrap());
    headers
}

fn metadata(versions: &[&str], topic: &str) -> Value {
    json!({"versions": versions, "forum_url": topic})
}

async fn create(state: &Arc<AppState>, path: &str, input: Option<Value>) -> Result<Response, AppError> {
    let mut payload = json!({"path": path, "markdown": "Testo invariato", "comment": "Prima revisione"});
    if let Some(input) = input {
        payload["metadata"] = input;
    }
    pages::create_page(State(state.clone()), headers(1), Json(serde_json::from_value(payload).unwrap())).await
}

async fn lease(state: &Arc<AppState>, page: i64, user: i64, revision: i64) -> String {
    let mut conn = state.database.acquire().await.unwrap();
    edit_locks::acquire(&mut conn, page, user, revision).await.unwrap().unwrap().token
}

async fn save(
    state: &Arc<AppState>, page: i64, user: i64, revision: i64, token: &str,
    markdown: &str, input: Option<Value>,
) -> Result<Response, AppError> {
    let headers = headers(user);
    let mut payload = json!({
        "page_id": page, "base_revision": revision, "token": token,
        "csrf": auth::edit_form_token(&headers).unwrap(),
        "markdown": markdown, "comment": "Modifica"
    });
    if let Some(input) = input {
        payload["metadata"] = input;
    }
    editing::update_page(
        State(state.clone()), Path("Prova".to_string()), headers,
        Json(serde_json::from_value(payload).unwrap()),
    ).await
}

async fn restore(
    state: &Arc<AppState>, page: i64, user: i64, current: i64, number: i64,
) -> Result<Response, AppError> {
    let headers = headers(user);
    let form = json!({
        "page_id": page, "expected_revision": current,
        "csrf": auth::restore_form_token(&headers).unwrap(), "comment": ""
    });
    pages::restore_revision(
        State(state.clone()), Path((number, "Prova".to_string())), headers,
        Form(serde_json::from_value(form).unwrap()),
    ).await
}

async fn cached_render(state: &Arc<AppState>, page: i64) -> (Option<String>, Option<String>, Option<i64>) {
    sqlx::query_as("SELECT html, toc_html, render_version FROM pages WHERE id = ?")
        .bind(page).fetch_one(&state.database).await.unwrap()
}

async fn assert_current_render(state: &Arc<AppState>, page: i64) {
    let source: String = sqlx::query_scalar("SELECT markdown FROM pages WHERE id = ?")
        .bind(page).fetch_one(&state.database).await.unwrap();
    let expected = crate::markdown::render_markdown(&source).unwrap();
    assert_eq!(
        cached_render(state, page).await,
        (Some(expected.html), Some(expected.toc_html), Some(crate::render_cache::RENDER_VERSION)),
    );
}

async fn current_number(state: &Arc<AppState>, page: i64) -> i64 {
    sqlx::query_scalar("SELECT MAX(revision_number) FROM page_revisions WHERE page_id = ?")
        .bind(page).fetch_one(&state.database).await.unwrap()
}

async fn current_metadata(state: &Arc<AppState>, page: i64) -> page_metadata::PageMetadata {
    let mut connection = state.database.acquire().await.unwrap();
    page_metadata::load_current(&mut connection, page).await.unwrap()
}

async fn historical_metadata(state: &Arc<AppState>, page: i64, number: i64) -> page_metadata::PageMetadata {
    let mut connection = state.database.acquire().await.unwrap();
    let id: i64 = sqlx::query_scalar(
        "SELECT id FROM page_revisions WHERE page_id = ? AND revision_number = ?",
    ).bind(page).bind(number).fetch_one(&mut *connection).await.unwrap();
    page_metadata::load_revision(&mut connection, id).await.unwrap()
}

async fn html(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    String::from_utf8(to_bytes(response.into_body(), 2_000_000).await.unwrap().to_vec()).unwrap()
}

#[tokio::test]
async fn custom_titles_preserve_paths_and_are_revisioned() {
    let state = fixture().await;

    // Creation uses the custom title, without renaming the path.
    let response = pages::create_page(
        State(state.clone()), headers(1), Json(serde_json::from_value(json!({
            "path": "Hardware/Video/Amd", "markdown": "Testo invariato",
            "custom_title": "  Schede video AMD  "
        })).unwrap()),
    ).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response_json: Value = serde_json::from_slice(
        &to_bytes(response.into_body(), 2_000_000).await.unwrap()
    ).unwrap();
    assert_eq!(response_json["redirect_url"], "/Hardware/Video/Amd");

    let title: String = sqlx::query_scalar("SELECT title FROM page_revisions WHERE page_id = 1")
        .fetch_one(&state.database).await.unwrap();
    assert_eq!(title, "Schede video AMD");
    let page_html = html(pages::view_page(
        State(state.clone()), Path("Hardware/Video/Amd".into()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(page_html.contains("Schede video AMD"));
    assert!(page_html.contains(">Hardware</a>") && page_html.contains(">Video</a>") && page_html.contains(">Amd</a>"));
    let editor_html = html(editing::show_edit_form(
        State(state.clone()), Path("Hardware/Video/Amd".into()), headers(1),
    ).await.unwrap()).await;
    assert!(editor_html.contains(r#"value="Schede video AMD""#));

    // Legacy creation, and clearing a custom title, select the last path segment.
    assert_eq!(create(&state, "Prova", None).await.unwrap().status(), StatusCode::OK);
    let page = 2;
    let editor_html = html(editing::show_edit_form(
        State(state.clone()), Path("Prova".into()), headers(1),
    ).await.unwrap()).await;
    assert!(editor_html.contains(r#"placeholder="Prova""#));
    assert!(editor_html.contains("name=\"custom_title\"\n        value=\"\""));

    // Helper keeps the text unchanged so title-only changes are exercised.
    async fn save_title(
        state: &Arc<AppState>, page: i64, base: i64, token: &str, title: &str,
    ) -> Result<Response, AppError> {
        let headers = headers(1);
        editing::update_page(
            State(state.clone()), Path("Prova".into()), headers.clone(),
            Json(serde_json::from_value(json!({
                "page_id": page, "base_revision": base, "token": token,
                "csrf": auth::edit_form_token(&headers).unwrap(),
                "markdown": "Testo invariato", "custom_title": title
            })).unwrap()),
        ).await
    }

    let token = lease(&state, page, 1, 1).await;
    assert!(matches!(save_title(&state, page, 1, &token, "prima\ndopo").await, Err(AppError::BadRequest(_))));
    assert_eq!(current_number(&state, page).await, 1);
    // Reuse the same lease after invalid input.
    assert_eq!(save_title(&state, page, 1, &token, "Titolo <personalizzato>").await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 2);
    let rendered = html(pages::view_page(
        State(state.clone()), Path("Prova".into()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(rendered.contains("Titolo &lt;personalizzato&gt;"));
    assert!(!rendered.contains("Titolo <personalizzato>"));

    let diff = html(pages::view_diff(
        State(state.clone()), Path("Prova".into()),
        Query(serde_json::from_value(json!({"old": 1, "new": 2})).unwrap()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(diff.contains("Titolo: Prova → Titolo &lt;personalizzato&gt;"));
    assert!(diff.contains("Nessuna differenza nel sorgente Markdown."));
    let token = lease(&state, page, 1, 2).await;
    assert_eq!(save_title(&state, page, 2, &token, "  Titolo <personalizzato>  ").await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 2);

    // A client omitting custom_title must not reset it.
    let token = lease(&state, page, 1, 2).await;
    assert_eq!(save(&state, page, 1, 2, &token, "Testo invariato", None).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 2);
    let token = lease(&state, page, 1, 2).await;
    assert_eq!(save_title(&state, page, 2, &token, " ").await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 3);

    // The existing restore route also restores the title, even without text edits.
    assert_eq!(restore(&state, page, 1, 3, 2).await.unwrap().status(), StatusCode::SEE_OTHER);
    assert_eq!(current_number(&state, page).await, 4);
    let titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM page_revisions WHERE page_id = ? ORDER BY revision_number",
    ).bind(page).fetch_all(&state.database).await.unwrap();
    assert_eq!(titles, vec!["Prova", "Titolo <personalizzato>", "Prova", "Titolo <personalizzato>"]);
    let snapshot: (String, String, String) = sqlx::query_as("SELECT path, title, markdown FROM pages WHERE id = ?")
        .bind(page).fetch_one(&state.database).await.unwrap();
    assert_eq!(snapshot, ("Prova".to_string(), "Titolo <personalizzato>".to_string(), "Testo invariato".to_string()));
    assert_current_render(&state, page).await;
}

#[tokio::test]
async fn metadata_only_edits_diff_and_restore_are_revisioned() {
    let state = fixture().await;
    // A different page also has revision 1 and must not share metadata.
    assert_eq!(create(&state, "Altra", None).await.unwrap().status(), StatusCode::OK);
    assert_eq!(create(&state, "Prova", Some(metadata(
        &["24.04", "22.04", "24.04"], "https://forum.ubuntu-it.org/viewtopic.php?f=46&t=620826",
    ))).await.unwrap().status(), StatusCode::OK);
    let page = 2;
    let first = current_metadata(&state, page).await;
    assert_eq!(first.versions(), &["22.04".to_string(), "24.04".to_string()]);
    assert_eq!(first.forum_topic_id(), Some(620826));
    assert_eq!(first, historical_metadata(&state, page, 1).await);
    assert_eq!(historical_metadata(&state, 1, 1).await, page_metadata::PageMetadata::default());

    let token = lease(&state, page, 1, 1).await;
    let second_input = metadata(&["20.04", "24.04"], "https://forum.ubuntu-it.org/viewtopic.php?t=641900");
    assert_eq!(save(&state, page, 1, 1, &token, "Testo invariato", Some(second_input)).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 2);
    let second = current_metadata(&state, page).await;
    assert_ne!(first, second);
    assert_eq!(second, historical_metadata(&state, page, 2).await);
    assert_eq!(first, historical_metadata(&state, page, 1).await);

    let old_html = html(pages::view_revision(
        State(state.clone()), Path((1, "Prova".into())), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(old_html.contains("22.04") && old_html.contains("620826"));
    assert!(!old_html.contains("641900"));
    let diff_html = html(pages::view_diff(
        State(state.clone()), Path("Prova".into()),
        Query(serde_json::from_value(json!({"old": 1, "new": 2})).unwrap()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(diff_html.contains("Metadati della guida"));
    assert!(diff_html.contains("620826") && diff_html.contains("641900"));
    assert!(diff_html.contains("Nessuna differenza nel sorgente Markdown."));

    // Order, duplicates or a cosmetic URL change are not an editorial change.
    let before: String = sqlx::query_scalar("SELECT updated_at FROM pages WHERE id = ?")
        .bind(page).fetch_one(&state.database).await.unwrap();
    let token = lease(&state, page, 1, 2).await;
    assert_eq!(save(&state, page, 1, 2, &token, "Testo invariato", Some(metadata(
        &["24.04", "20.04", "20.04"], "https://forum.ubuntu-it.org/viewtopic.php?f=46&t=0641900",
    ))).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 2);
    let after: String = sqlx::query_scalar("SELECT updated_at FROM pages WHERE id = ?")
        .bind(page).fetch_one(&state.database).await.unwrap();
    assert_eq!(before, after);
    // The no-op consumed its lease; this other user can acquire immediately.
    let token = lease(&state, page, 2, 2).await;
    assert_eq!(restore(&state, page, 1, 2, 1).await.unwrap().status(), StatusCode::CONFLICT);
    {
        let mut conn = state.database.acquire().await.unwrap();
        assert!(edit_locks::release(&mut conn, page, 2, &token).await.unwrap());
    }

    // Metadata-only restore, then identical restore.
    assert_eq!(restore(&state, page, 1, 2, 1).await.unwrap().status(), StatusCode::SEE_OTHER);
    assert_eq!(current_number(&state, page).await, 3);
    assert_eq!(current_metadata(&state, page).await, first);
    assert_eq!(historical_metadata(&state, page, 3).await, first);
    let stale = restore(&state, page, 1, 2, 1).await.unwrap();
    assert_eq!(stale.headers().get(header::LOCATION).unwrap().to_str().unwrap(), "/~ripristina/1/Prova?changed=1");
    // Set an old timestamp in this synthetic fixture to detect accidental updates
    // even if the operations execute within the same second.
    sqlx::query("UPDATE pages SET updated_at = '2000-01-01 00:00:00' WHERE id = ?")
        .bind(page).execute(&state.database).await.unwrap();
    assert_eq!(restore(&state, page, 1, 3, 1).await.unwrap().status(), StatusCode::SEE_OTHER);
    let unchanged_date: String = sqlx::query_scalar("SELECT updated_at FROM pages WHERE id = ?")
        .bind(page).fetch_one(&state.database).await.unwrap();
    assert_eq!(unchanged_date, "2000-01-01 00:00:00");
    assert_eq!(current_number(&state, page).await, 3);

    // A legacy editor sends no metadata; text edits preserve and snapshot it.
    let token = lease(&state, page, 1, 3).await;
    assert_eq!(save(&state, page, 1, 3, &token, "Nuovo testo", None).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 4);
    assert_eq!(historical_metadata(&state, page, 4).await, first);

    // Explicit empty fields clear metadata and are snapshotted.
    let token = lease(&state, page, 1, 4).await;
    assert_eq!(save(&state, page, 1, 4, &token, "Nuovo testo", Some(metadata(&[], ""))).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, page).await, 5);
    assert_eq!(current_metadata(&state, page).await, page_metadata::PageMetadata::default());
    assert_eq!(historical_metadata(&state, page, 5).await, page_metadata::PageMetadata::default());
    assert_eq!(historical_metadata(&state, page, 1).await, first);
    assert_eq!(historical_metadata(&state, page, 2).await, second);
}

#[tokio::test]
async fn invalid_metadata_and_snapshot_errors_roll_back_everything() {
    let state = fixture().await;
    let invalid = metadata(&["99.99"], "");
    assert!(matches!(create(&state, "Prova", Some(invalid.clone())).await, Err(AppError::InvalidMetadata(_))));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages").fetch_one(&state.database).await.unwrap();
    assert_eq!(count, 0);
    assert!(create(&state, "Prova", None).await.unwrap().status().is_success());
    let original_cache = cached_render(&state, 1).await;
    assert_current_render(&state, 1).await;
    let token = lease(&state, 1, 1, 1).await;

    // Unauthorized user and stale revision cannot consume the genuine lease.
    let valid = metadata(&["24.04"], "https://forum.ubuntu-it.org/viewtopic.php?t=620826");
    assert_eq!(save(&state, 1, 2, 1, &token, "Testo alterato", Some(valid.clone())).await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(save(&state, 1, 1, 2, &token, "Testo alterato", Some(valid.clone())).await.unwrap().status(), StatusCode::CONFLICT);
    assert!(matches!(save(&state, 1, 1, 1, &token, "Testo alterato", Some(invalid)).await, Err(AppError::InvalidMetadata(_))));
    assert!(matches!(save(&state, 1, 1, 1, &token, "Testo alterato", Some(metadata(&[], "https://evil.test/viewtopic.php?t=1"))).await, Err(AppError::InvalidMetadata(_))));

    assert_eq!(cached_render(&state, 1).await, original_cache);

    // Force a database error at the last snapshot write, after updating current state.
    sqlx::query(
        "CREATE TRIGGER fail_snapshot BEFORE INSERT ON page_revision_ubuntu_releases
         BEGIN SELECT RAISE(ABORT, 'test failure'); END",
    ).execute(&state.database).await.unwrap();
    assert!(matches!(save(&state, 1, 1, 1, &token, "Testo alterato", Some(valid.clone())).await, Err(AppError::Internal(_))));
    assert_eq!(current_number(&state, 1).await, 1);
    let markdown: String = sqlx::query_scalar("SELECT markdown FROM pages WHERE id = 1").fetch_one(&state.database).await.unwrap();
    assert_eq!(markdown, "Testo invariato");
    assert_eq!(cached_render(&state, 1).await, original_cache);
    assert_eq!(current_metadata(&state, 1).await, page_metadata::PageMetadata::default());
    sqlx::query("DROP TRIGGER fail_snapshot").execute(&state.database).await.unwrap();

    // The original lock was restored by rollback, so the same token works.
    assert_eq!(save(&state, 1, 1, 1, &token, "Testo alterato", Some(valid.clone())).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, 1).await, 2);
    assert_current_render(&state, 1).await;
    assert_ne!(cached_render(&state, 1).await, original_cache);
    assert_eq!(current_metadata(&state, 1).await, historical_metadata(&state, 1, 2).await);
    let token = lease(&state, 1, 1, 2).await;

    // A protected page cannot be restored by a standard user.
    sqlx::query("UPDATE pages SET is_protected = 1 WHERE id = 1").execute(&state.database).await.unwrap();
    assert_eq!(save(&state, 1, 1, 2, &token, "Modifica non autorizzata", Some(valid)).await.unwrap().status(), StatusCode::CONFLICT);
    // Revoking permission does not allow another writer to bypass a live lock.
    assert_eq!(restore(&state, 1, 1, 2, 1).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(restore(&state, 1, 2, 2, 1).await.unwrap().status(), StatusCode::CONFLICT);
    {
        let mut conn = state.database.acquire().await.unwrap();
        assert!(edit_locks::release(&mut conn, 1, 1, &token).await.unwrap());
    }
    assert_eq!(restore(&state, 1, 2, 2, 1).await.unwrap().status(), StatusCode::SEE_OTHER);
    assert_eq!(current_number(&state, 1).await, 3);
    assert_eq!(current_metadata(&state, 1).await, page_metadata::PageMetadata::default());
    let markdown: String = sqlx::query_scalar("SELECT markdown FROM pages WHERE id = 1").fetch_one(&state.database).await.unwrap();
    assert_eq!(markdown, "Testo invariato");
    assert_eq!(cached_render(&state, 1).await, original_cache);
    assert_current_render(&state, 1).await;
}


#[tokio::test]
async fn forum_only_and_versions_only_are_independent() {
    let state = fixture().await;
    assert!(create(&state, "Prova", Some(metadata(
        &[], "https://forum.ubuntu-it.org/viewtopic.php?t=641900",
    ))).await.unwrap().status().is_success());
    let first = historical_metadata(&state, 1, 1).await;
    assert!(first.versions().is_empty());
    assert_eq!(first.forum_topic_id(), Some(641900));

    let token = lease(&state, 1, 1, 1).await;
    assert!(save(&state, 1, 1, 1, &token, "Testo invariato", Some(metadata(
        &["24.04"], "",
    ))).await.unwrap().status().is_success());
    let second = historical_metadata(&state, 1, 2).await;
    assert_eq!(second.versions().len(), 1);
    assert_eq!(second.forum_topic_id(), None);
    assert_eq!(first, historical_metadata(&state, 1, 1).await);
    assert_eq!(second, current_metadata(&state, 1).await);
}

#[test]
fn supplied_metadata_requires_both_fields() {
    assert!(serde_json::from_value::<page_metadata::MetadataInput>(
        json!({"versions": ["24.04"]})
    ).is_err());
    assert!(serde_json::from_value::<page_metadata::MetadataInput>(
        json!({"versions": [], "forum_url": "", "forum_topic_id": 1})
    ).is_err());
    assert!(serde_json::from_value::<page_metadata::MetadataInput>(
        json!({"versions": [], "forum_url": ""})
    ).is_ok());
}


#[tokio::test]
async fn editor_shows_empty_or_preselected_metadata_without_acquiring_a_lock() {
    let state = fixture().await;
    let create_html = html(pages::show_create_form(State(state.clone()), headers(1)).await.unwrap()).await;
    assert!(create_html.contains(r#"id="guide-metadata""#));
    assert!(create_html.contains(r#"data-release-support="previous""#));
    assert!(create_html.contains("metadata-forum-url"));
    assert!(!create_html.lines().any(|line| line.contains(r#"name="ubuntu_versions""#) && line.contains(" checked")));
    assert!(create(&state, "Prova", Some(metadata(
        &["4.10", "24.04"], "https://forum.ubuntu-it.org/viewtopic.php?f=46&t=620826",
    ))).await.unwrap().status().is_success());

    let response = editing::show_edit_form(
        State(state.clone()), Path("Prova".into()), headers(1),
    ).await.unwrap();
    assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap().to_str().unwrap(), "no-store");
    let edit_html = html(response).await;
    for version in ["4.10", "24.04"] {
        let line = edit_html.lines().find(|line| line.contains(r#"name="ubuntu_versions""#)
            && line.contains(format!(r#"value="{version}""#).as_str())).unwrap();
        assert!(line.contains(" checked") && line.contains(" disabled"));
    }
    assert!(edit_html.lines().any(|line| line.contains(r#"name="ubuntu_versions""#) && line.contains(r#"value="4.10""#)
        && line.contains(r#"data-release-support="previous""#)));
    assert!(edit_html.contains("620826"));
    assert!(edit_html.contains(r#"data-base-revision="1""#));
    let locks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_edit_locks")
        .fetch_one(&state.database).await.unwrap();
    assert_eq!(locks, 0);
}

#[test]
fn metadata_errors_are_readable_by_the_json_editor() {
    let response = AppError::InvalidMetadata("Indirizzo non valido.".into()).into_response();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(response.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap().starts_with("text/plain"));
}

/// The public view derives support on each read, without editing the snapshot.
#[tokio::test]
async fn published_metadata_bar_is_optional_and_reflects_current_support() {
    let state = fixture().await;
    // Make the supported/previous distinction independent of the test runner's
    // date (within the project's expected catalog lifetime).
    sqlx::query("UPDATE ubuntu_releases SET standard_support_ends_on = '2098-01-01', pro_support_ends_on = '2099-01-01' WHERE version = '24.04'")
        .execute(&state.database).await.unwrap();

    sqlx::query("UPDATE ubuntu_releases SET pro_support_ends_on = '2099-01-01' WHERE version = '20.04'")
        .execute(&state.database).await.unwrap();
    let topic = "https://forum.ubuntu-it.org/viewtopic.php?t=620826";
    for (path, input) in [
        ("Senza", None),
        ("SoloForum", Some(metadata(&[], topic))),
        ("Standard", Some(metadata(&["24.04"], ""))),
        ("Mista", Some(metadata(&["4.10", "20.04", "24.04"], topic))),
        ("Pro", Some(metadata(&["4.10", "20.04"], topic))),
        ("Precedente", Some(metadata(&["4.10"], ""))),
    ] {
        assert!(create(&state, path, input).await.unwrap().status().is_success());
    }

    async fn published(state: &Arc<AppState>, path: &str) -> String {
        html(pages::view_page(
            State(state.clone()), Path(path.to_string()), HeaderMap::new(),
        ).await.unwrap()).await
    }

    fn bar(body: &str) -> &str {
        let start = body.find("<section class=\"guide-metadata-bar").unwrap();
        let end = start + body[start..].find("</section>").unwrap();
        &body[start..end]
    }

    let empty = published(&state, "Senza").await;
    assert!(!empty.contains("guide-metadata-bar"));
    assert!(empty.contains("Testo invariato"));

    let forum = published(&state, "SoloForum").await;
    let forum_bar = bar(&forum);
    assert!(forum_bar.contains("Segnala qui.") && forum_bar.contains("620826"));
    assert!(!forum_bar.contains("Guida testata con Ubuntu"));
    assert!(!forum_bar.contains("guide-metadata-pro") && !forum_bar.contains("guide-metadata-obsolete"));

    let standard = published(&state, "Standard").await;
    let standard_bar = bar(&standard);
    assert!(standard_bar.contains("Guida testata con Ubuntu:") && standard_bar.contains("24.04"));
    assert!(!standard_bar.contains("guide-metadata-forum"));
    assert!(!standard_bar.contains("guide-metadata-pro") && !standard_bar.contains("guide-metadata-obsolete"));

    let mixed = published(&state, "Mista").await;
    let mixed_bar = bar(&mixed);
    assert!(mixed_bar.contains("24.04") && mixed_bar.contains("620826"));
    assert!(!mixed_bar.contains("4.10") && !mixed_bar.contains("20.04"));
    assert!(!mixed_bar.contains("guide-metadata-pro") && !mixed_bar.contains("guide-metadata-obsolete"));

    let pro = published(&state, "Pro").await;
    let pro_bar = bar(&pro);
    assert!(pro_bar.contains("guide-metadata-pro"));
    assert!(pro_bar.contains("Ubuntu Pro:") && pro_bar.contains("20.04"));
    assert!(!pro_bar.contains("4.10"));
    assert!(pro_bar.contains("Clicca qui!") && pro_bar.contains("/Partecipa"));
    assert!(pro_bar.contains("620826"));
    // The heading, breadcrumbs and actions precede the bar, which precedes main.
    assert!(mixed.find("class=\"page-heading-main\"").unwrap() < mixed.find("class=\"breadcrumb\"").unwrap());
    assert!(mixed.find("class=\"breadcrumb\"").unwrap() < mixed.find("class=\"page-actions-bar\"").unwrap());
    assert!(mixed.find("class=\"page-actions-bar\"").unwrap() < mixed.find("class=\"guide-metadata-bar").unwrap());
    assert!(mixed.find("class=\"guide-metadata-bar").unwrap() < mixed.find("<main").unwrap());

    let previous = published(&state, "Precedente").await;
    let previous_bar = bar(&previous);
    assert!(previous_bar.contains("guide-metadata-obsolete"));
    assert!(previous_bar.contains("versioni obsolete") && !previous_bar.contains("4.10"));
    assert!(previous_bar.contains("Clicca qui!"));

    // The source and the historical view must not pick up the current bar.
    let source = html(pages::view_source(
        State(state.clone()), Path("Mista".into()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(!source.contains("guide-metadata-bar"));
    let history = html(pages::view_revision(
        State(state.clone()), Path((1, "Mista".into())), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(!history.contains("guide-metadata-bar"));
    assert!(history.contains("4.10") && history.contains("24.04") && history.contains("620826"));

    // Simulate a support policy transition without writing to pages/revisions.
    sqlx::query("UPDATE ubuntu_releases SET standard_support_ends_on = '2025-01-01' WHERE version = '24.04'")
        .execute(&state.database).await.unwrap();
    let expired = published(&state, "Standard").await;
    assert!(bar(&expired).contains("guide-metadata-pro"));
    assert!(bar(&expired).contains("24.04"));
    sqlx::query("UPDATE ubuntu_releases SET pro_support_ends_on = '2025-01-02' WHERE version = '24.04'")
        .execute(&state.database).await.unwrap();
    let obsolete = published(&state, "Standard").await;
    assert!(bar(&obsolete).contains("guide-metadata-obsolete"));
    assert!(!bar(&obsolete).contains("24.04"));
    let page_id: i64 = sqlx::query_scalar("SELECT id FROM pages WHERE path = 'Standard'")
        .fetch_one(&state.database).await.unwrap();
    assert_eq!(current_number(&state, page_id).await, 1);
    assert_eq!(current_metadata(&state, page_id).await, historical_metadata(&state, page_id, 1).await);
}


#[tokio::test]
async fn occupied_edit_lock_returns_an_explicit_utc_deadline() {
    let state = fixture().await;
    assert!(create(&state, "Prova", None).await.unwrap().status().is_success());
    let _token = lease(&state, 1, 1, 1).await;
    let expires_at: String = sqlx::query_scalar(
        "SELECT expires_at FROM page_edit_locks WHERE page_id = 1",
    ).fetch_one(&state.database).await.unwrap();
    let headers = headers(2);
    let request = json!({
        "page_id": 1, "base_revision": 1,
        "csrf": auth::edit_form_token(&headers).unwrap()
    });
    let response = editing::acquire_lock(
        State(state.clone()), headers, Json(serde_json::from_value(request).unwrap()),
    ).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(response.headers().get(header::CONTENT_TYPE).unwrap(), "application/json");
    let data: Value = serde_json::from_slice(
        &to_bytes(response.into_body(), 4096).await.unwrap(),
    ).unwrap();
    assert_eq!(data["code"], "lock_held");
    assert_eq!(data["nickname"], "ciao");
    assert_eq!(data["expires_at"], format!("{}Z", expires_at.replace(' ', "T")));
    assert!(data.get("token").is_none());
}

#[tokio::test]
async fn editor_suggests_only_recent_distinct_comments_of_authenticated_author() {
    let state = fixture().await;
    let empty = html(pages::show_create_form(State(state.clone()), headers(1)).await.unwrap()).await;
    assert!(!empty.contains("revision-comment-suggestions"));

    // Create revisions on different pages, including repeated comments,
    // a blank comment, and text that must be escaped inside an HTML attribute.
    for i in 0..22 {
        let response = pages::create_page(
            State(state.clone()), headers(1),
            Json(serde_json::from_value(json!({
                "path": format!("Pagina{i}"),
                "markdown": "Testo",
                "comment": format!("Commento {i:02}"),
            })).unwrap()),
        ).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    for (user, path, comment) in [
        (2, "Bau", "Commento soltanto di bau"),
        (1, "Ripetuto", "Commento 21"),
        (1, "Vuoto", "   "),
        (1, "Speciale", r#"Citazione "x" <script>alert(1)</script>"#),
    ] {
        let response = pages::create_page(
            State(state.clone()), headers(user),
            Json(serde_json::from_value(json!({
                "path": path, "markdown": "Testo", "comment": comment,
            })).unwrap()),
        ).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    let response = pages::show_create_form(State(state.clone()), headers(1)).await.unwrap();
    assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap().to_str().unwrap(), "no-store");
    let create_html = html(response).await;
    let options = create_html.split(r#"<datalist id="revision-comment-suggestions">"#)
        .nth(1).unwrap().split("</datalist>").next().unwrap();
    assert_eq!(options.matches("<option value=").count(), 20);
    assert_eq!(options.matches(r#"value="Commento 21""#).count(), 1);
    assert!(options.find("Citazione").unwrap() < options.find("Commento 21").unwrap());
    assert!(options.contains("&lt;script&gt;"));
    assert!(!options.contains("<script>"));
    assert!(!options.contains("Commento soltanto di bau"));
    assert!(!options.contains(r#"value="Commento 00""#));
    assert!(!options.contains(r#"value="""#));

    let edit_html = html(editing::show_edit_form(
        State(state.clone()), Path("Pagina0".into()), headers(1),
    ).await.unwrap()).await;
    assert!(edit_html.contains(options));
    assert!(edit_html.contains(r#"list="revision-comment-suggestions""#));
    let locks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_edit_locks")
        .fetch_one(&state.database).await.unwrap();
    assert_eq!(locks, 0);

    let other = html(pages::show_create_form(State(state.clone()), headers(2)).await.unwrap()).await;
    assert!(other.contains(r#"value="Commento soltanto di bau""#));
    assert!(!other.contains(r#"value="Commento 21""#));
    assert_eq!(
        pages::show_create_form(State(state.clone()), HeaderMap::new()).await.unwrap().status(),
        StatusCode::SEE_OTHER,
    );
}

#[tokio::test]
async fn pregenerated_cache_follows_canonical_writes_and_not_reads() {
    let state = fixture().await;
    let first = "[IND-3]\n\n# Titolo\n\n## Sezione\n\n<script>alert(1)</script>\n\n**Testo**";
    let response = pages::create_page(
        State(state.clone()), headers(1), Json(serde_json::from_value(json!({
            "path": "Prova", "markdown": first, "comment": "Prima versione",
        })).unwrap()),
    ).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let initial_cache = cached_render(&state, 1).await;
    assert_current_render(&state, 1).await;
    assert!(!initial_cache.0.as_ref().unwrap().contains("<script"));
    assert!(!initial_cache.1.as_ref().unwrap().is_empty());

    // A changed source produces a new cache and revision, including an empty TOC.
    let second = "Solo testo";
    let token = lease(&state, 1, 1, 1).await;
    assert_eq!(save(&state, 1, 1, 1, &token, second, None).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, 1).await, 2);
    assert_current_render(&state, 1).await;
    let second_cache = cached_render(&state, 1).await;
    assert_ne!(initial_cache, second_cache);
    assert_eq!(second_cache.1.as_deref(), Some(""));

    // Metadata-only edit keeps the rendered bytes identical but creates a revision.
    let token = lease(&state, 1, 1, 2).await;
    assert_eq!(save(&state, 1, 1, 2, &token, second, Some(metadata(&["24.04"], "")))
        .await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, 1).await, 3);
    assert_eq!(cached_render(&state, 1).await, second_cache);

    let token = lease(&state, 1, 1, 3).await;
    assert_eq!(save(&state, 1, 1, 3, &token, second, None).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, 1).await, 3);
    assert_eq!(cached_render(&state, 1).await, second_cache);

    // An identical save must not change editorial timestamps or revision count.
    // The legacy NULL state is intentionally left to the later backfill step.
    sqlx::query("UPDATE pages SET updated_at='2000-01-01 00:00:00',
        html=NULL,toc_html=NULL,render_version=NULL WHERE id=1")
        .execute(&state.database).await.unwrap();
    let token = lease(&state, 1, 1, 3).await;
    assert_eq!(save(&state, 1, 1, 3, &token, second, None).await.unwrap().status(), StatusCode::OK);
    assert_eq!(current_number(&state, 1).await, 3);
    assert_eq!(cached_render(&state, 1).await, (None, None, None));
    let timestamp: String = sqlx::query_scalar("SELECT updated_at FROM pages WHERE id=1")
        .fetch_one(&state.database).await.unwrap();
    assert_eq!(timestamp, "2000-01-01 00:00:00");

    // Uncached pages still render dynamically, without writing on read.
    let body = html(pages::view_page(State(state.clone()), Path("Prova".into()), HeaderMap::new())
        .await.unwrap()).await;
    assert!(body.contains(second));
    assert_eq!(cached_render(&state, 1).await, (None, None, None));

    // A restoration failure also rolls back the page and cache together.
    sqlx::query("CREATE TRIGGER fail_restore_revision BEFORE INSERT ON page_revisions
        BEGIN SELECT RAISE(ABORT, 'test failure'); END")
        .execute(&state.database).await.unwrap();
    assert!(matches!(restore(&state, 1, 1, 3, 1).await, Err(AppError::Internal(_))));
    assert_eq!(current_number(&state, 1).await, 3);
    assert_eq!(cached_render(&state, 1).await, (None, None, None));
    let source: String = sqlx::query_scalar("SELECT markdown FROM pages WHERE id=1")
        .fetch_one(&state.database).await.unwrap();
    assert_eq!(source, second);
    sqlx::query("DROP TRIGGER fail_restore_revision").execute(&state.database).await.unwrap();

    assert_eq!(restore(&state, 1, 1, 3, 1).await.unwrap().status(), StatusCode::SEE_OTHER);
    assert_eq!(current_number(&state, 1).await, 4);
    assert_current_render(&state, 1).await;
    assert_eq!(cached_render(&state, 1).await, initial_cache);
    let historical: Vec<String> = sqlx::query_scalar(
        "SELECT markdown FROM page_revisions WHERE page_id=1 ORDER BY revision_number"
    ).fetch_all(&state.database).await.unwrap();
    assert_eq!(historical, vec![first.to_string(), second.to_string(), second.to_string(), first.to_string()]);
    let old_body = html(pages::view_revision(
        State(state.clone()), Path((2, "Prova".into())), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(old_body.contains(second));
    assert_eq!(cached_render(&state, 1).await, initial_cache);
}

#[tokio::test]
async fn pregenerated_creation_rolls_back_if_first_revision_fails() {
    let state = fixture().await;
    sqlx::query("CREATE TRIGGER fail_first_revision BEFORE INSERT ON page_revisions
        BEGIN SELECT RAISE(ABORT, 'test failure'); END")
        .execute(&state.database).await.unwrap();
    assert!(matches!(create(&state, "Prova", None).await, Err(AppError::Internal(_))));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages")
        .fetch_one(&state.database).await.unwrap();
    assert_eq!(count, 0);
    sqlx::query("DROP TRIGGER fail_first_revision").execute(&state.database).await.unwrap();
    assert!(create(&state, "Prova", None).await.unwrap().status().is_success());
    assert_current_render(&state, 1).await;
}

#[tokio::test]
async fn pregenerated_views_use_valid_cache_and_fall_back_without_writes() {
    let state = fixture().await;
    let source = "[IND-3]\n\n# Titolo\n\n## Sezione\n\n**Testo canonico**";
    let response = pages::create_page(
        State(state.clone()), headers(1), Json(serde_json::from_value(json!({
            "path": "Prova", "markdown": source,
            "metadata": metadata(&["24.04"], "https://forum.ubuntu-it.org/viewtopic.php?t=620826"),
        })).unwrap()),
    ).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let initial_cache = cached_render(&state, 1).await;

    async fn published(state: &Arc<AppState>, headers: HeaderMap) -> String {
        html(pages::view_page(State(state.clone()), Path("Prova".into()), headers).await.unwrap()).await
    }

    // The full response is identical for a genuine hit and a dynamic miss.
    let cached_response = published(&state, HeaderMap::new()).await;
    assert!(cached_response.contains("<strong>Testo canonico</strong>"));
    assert!(cached_response.contains("desktop-only-toc"));
    assert!(cached_response.contains("620826"));
    sqlx::query("UPDATE pages SET html=NULL,toc_html=NULL,render_version=NULL WHERE id=1")
        .execute(&state.database).await.unwrap();
    let dynamic_response = published(&state, HeaderMap::new()).await;
    assert_eq!(cached_response, dynamic_response);
    assert_eq!(cached_render(&state, 1).await, (None, None, None));

    // An unrecognized renderer version is never shown, even if both strings exist.
    sqlx::query("UPDATE pages SET html='<p>OLD_CACHE_MARKER</p>',
        toc_html='<p>OLD_TOC_MARKER</p>',render_version=? WHERE id=1")
        .bind(crate::render_cache::RENDER_VERSION + 1)
        .execute(&state.database).await.unwrap();
    let stale_cache = cached_render(&state, 1).await;
    assert_eq!(published(&state, HeaderMap::new()).await, dynamic_response);
    assert_eq!(cached_render(&state, 1).await, stale_cache);

    // Harmless synthetic markers in this isolated DB prove the cache really is
    // selected, rather than a second dynamic render yielding the same bytes.
    sqlx::query("UPDATE pages SET html='<p>CACHE_HIT_MARKER</p>',
        toc_html='<p>TOC_HIT_MARKER</p>',render_version=?,is_protected=1 WHERE id=1")
        .bind(crate::render_cache::RENDER_VERSION)
        .execute(&state.database).await.unwrap();
    let marker_cache = cached_render(&state, 1).await;
    let anonymous = published(&state, HeaderMap::new()).await;
    assert!(anonymous.contains("<p>CACHE_HIT_MARKER</p>"));
    assert!(anonymous.contains("<p>TOC_HIT_MARKER</p>"));
    assert!(!anonymous.contains("Testo canonico"));
    assert!(anonymous.contains("620826"));
    assert!(anonymous.contains("Pagina protetta"));
    let standard = published(&state, headers(1)).await;
    let admin = published(&state, headers(2)).await;
    assert!(!standard.contains(">Modifica</a>"));
    assert!(admin.contains(">Modifica</a>"));
    assert!(admin.contains("CACHE_HIT_MARKER") && standard.contains("CACHE_HIT_MARKER"));

    // Original source and revision views must ignore even a current-version cache.
    let source_body = html(pages::view_source(
        State(state.clone()), Path("Prova".into()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(source_body.contains("**Testo canonico**"));
    assert!(!source_body.contains("CACHE_HIT_MARKER"));
    let revision_body = html(pages::view_revision(
        State(state.clone()), Path((1, "Prova".into())), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(revision_body.contains("<strong>Testo canonico</strong>"));
    assert!(!revision_body.contains("CACHE_HIT_MARKER"));
    assert_eq!(cached_render(&state, 1).await, marker_cache);
    assert_eq!(current_number(&state, 1).await, 1);

    // Restore the genuine cache in the fixture; no production DB is involved.
    sqlx::query("UPDATE pages SET html=?,toc_html=?,render_version=?,is_protected=0 WHERE id=1")
        .bind(initial_cache.0.as_deref()).bind(initial_cache.1.as_deref()).bind(initial_cache.2)
        .execute(&state.database).await.unwrap();
    assert_current_render(&state, 1).await;
    assert_eq!(published(&state, HeaderMap::new()).await, cached_response);
}

#[tokio::test]
async fn pregenerated_home_accepts_empty_cached_strings() {
    let state = fixture().await;
    assert!(create(&state, "Documentazione", None).await.unwrap().status().is_success());
    // Empty strings (not NULL) are valid: do not fall back to "Testo invariato".
    sqlx::query("UPDATE pages SET html='',toc_html='',render_version=? WHERE id=1")
        .bind(crate::render_cache::RENDER_VERSION)
        .execute(&state.database).await.unwrap();
    let before = cached_render(&state, 1).await;
    let body = html(pages::view_home(State(state.clone()), HeaderMap::new()).await.unwrap()).await;
    assert!(body.contains("wiki-content"));
    assert!(!body.contains("Testo invariato"));
    assert!(!body.contains("desktop-only-toc"));
    assert_eq!(cached_render(&state, 1).await, before);
}

fn category_metadata(ids: &[i64]) -> Value {
    json!({"versions": ["24.04"], "forum_url": "", "category_ids": ids})
}

fn category_ids(metadata: &page_metadata::PageMetadata) -> Vec<i64> {
    metadata.categories().iter().map(|category| category.id).collect()
}

#[tokio::test]
async fn category_memberships_are_optional_validated_and_revisioned() {
    let state = fixture().await;
    let hardware: i64 = sqlx::query_scalar("SELECT id FROM categories WHERE name='Hardware'")
        .fetch_one(&state.database).await.unwrap();
    let review: i64 = sqlx::query_scalar("SELECT id FROM categories WHERE name='DaRevisionare'")
        .fetch_one(&state.database).await.unwrap();
    let wiki_doc: i64 = sqlx::query_scalar("SELECT id FROM categories WHERE name='WikiDoc'")
        .fetch_one(&state.database).await.unwrap();

    // Invalid IDs must roll back creation entirely.
    assert!(matches!(create(&state, "Prova", Some(category_metadata(&[0]))).await,
        Err(AppError::InvalidMetadata(_))));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pages")
        .fetch_one(&state.database).await.unwrap(), 0);

    let form = html(pages::show_create_form(State(state.clone()), headers(1)).await.unwrap()).await;
    assert_eq!(form.matches(r#"name="category_ids""#).count(), 29);
    assert!(form.contains("Comunità") && form.contains("Accessibilità"));
    assert!(!form.lines().any(|line| line.contains(r#"name="category_ids""#) && line.contains(" checked")));

    // A standard authorized user can assign existing categories, but cannot create
    // them implicitly. Duplicates are normalized to a set in ID order.
    assert!(create(&state, "Prova", Some(category_metadata(&[review, hardware, hardware])))
        .await.unwrap().status().is_success());
    let first = current_metadata(&state, 1).await;
    assert_eq!(category_ids(&first), vec![hardware, review]);
    assert_eq!(historical_metadata(&state, 1, 1).await, first);

    let form = html(editing::show_edit_form(
        State(state.clone()), Path("Prova".into()), headers(1),
    ).await.unwrap()).await;
    for id in [hardware, review] {
        let line = form.lines().find(|line| line.contains(r#"name="category_ids""#)
            && line.contains(format!(r#"value="{id}""#).as_str())).unwrap();
        assert!(line.contains(" checked") && line.contains(" disabled"));
    }

    // A metadata-only edit with a valid cache must not touch the renderer bundle.
    let cache = cached_render(&state, 1).await;
    sqlx::query("CREATE TRIGGER protect_cache BEFORE UPDATE OF html,toc_html,render_version ON pages
        BEGIN SELECT RAISE(ABORT, 'metadata edit must reuse cache'); END")
        .execute(&state.database).await.unwrap();
    let token = lease(&state, 1, 1, 1).await;
    assert!(matches!(save(&state, 1, 1, 1, &token, "Testo invariato",
        Some(category_metadata(&[999_999]))).await, Err(AppError::InvalidMetadata(_))));
    // Failed validation leaves the lease and original revision available.
    assert_eq!(current_number(&state, 1).await, 1);
    assert_eq!(current_metadata(&state, 1).await, first);
    assert!(save(&state, 1, 1, 1, &token, "Testo invariato",
        Some(category_metadata(&[wiki_doc, review]))).await.unwrap().status().is_success());
    assert_eq!(current_number(&state, 1).await, 2);
    assert_eq!(cached_render(&state, 1).await, cache);
    assert_eq!(category_ids(&historical_metadata(&state, 1, 2).await), vec![review, wiki_doc]);
    assert_eq!(historical_metadata(&state, 1, 1).await, first);

    let body = html(pages::view_page(
        State(state.clone()), Path("Prova".into()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(body.contains("page-category") && body.contains("WikiDoc") && body.contains("DaRevisionare"));
    assert!(!body.contains(">Hardware</a>"));
    let old_body = html(pages::view_revision(
        State(state.clone()), Path((1, "Prova".into())), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(old_body.contains(">Hardware</a>") && !old_body.contains(">WikiDoc</a>"));
    let diff = html(pages::view_diff(
        State(state.clone()), Path("Prova".into()),
        Query(serde_json::from_value(json!({"old":1,"new":2})).unwrap()), HeaderMap::new(),
    ).await.unwrap()).await;
    assert!(diff.contains("Categorie aggiunte:</strong> WikiDoc"));
    assert!(diff.contains("Categorie rimosse:</strong> Hardware"));
    assert!(diff.contains("Nessuna differenza nel sorgente Markdown"));

    // Reordering and duplicate IDs, with other metadata unchanged, is a no-op.
    let token = lease(&state, 1, 1, 2).await;
    assert!(save(&state, 1, 1, 2, &token, "Testo invariato",
        Some(category_metadata(&[review, wiki_doc, review]))).await.unwrap().status().is_success());
    assert_eq!(current_number(&state, 1).await, 2);

    // Restoration of the original set is itself a metadata-only revision.
    assert_eq!(restore(&state, 1, 1, 2, 1).await.unwrap().status(), StatusCode::SEE_OTHER);
    assert_eq!(current_number(&state, 1).await, 3);
    assert_eq!(current_metadata(&state, 1).await, first);
    assert_eq!(historical_metadata(&state, 1, 3).await, first);
    assert_eq!(cached_render(&state, 1).await, cache);

    // An older metadata payload may change releases, but omission of category_ids
    // must preserve the category associations. A missing metadata object also does.
    let token = lease(&state, 1, 1, 3).await;
    assert!(save(&state, 1, 1, 3, &token, "Testo invariato",
        Some(metadata(&["22.04"], ""))).await.unwrap().status().is_success());
    assert_eq!(category_ids(&historical_metadata(&state, 1, 4).await), vec![hardware, review]);
    sqlx::query("DROP TRIGGER protect_cache").execute(&state.database).await.unwrap();
    let token = lease(&state, 1, 1, 4).await;
    assert!(save(&state, 1, 1, 4, &token, "Nuovo testo", None).await.unwrap().status().is_success());
    assert_eq!(category_ids(&historical_metadata(&state, 1, 5).await), vec![hardware, review]);

    // Explicit [] clears memberships, not the catalog or previous snapshots.
    let token = lease(&state, 1, 1, 5).await;
    assert!(save(&state, 1, 1, 5, &token, "Nuovo testo",
        Some(category_metadata(&[]))).await.unwrap().status().is_success());
    assert!(current_metadata(&state, 1).await.categories().is_empty());
    assert!(historical_metadata(&state, 1, 6).await.categories().is_empty());
    assert_eq!(historical_metadata(&state, 1, 1).await, first);
}

#[tokio::test]
async fn non_editor_revisions_snapshot_categories_and_snapshot_failure_rolls_back() {
    let state = fixture().await;
    let hardware: i64 = sqlx::query_scalar("SELECT id FROM categories WHERE name='Hardware'")
        .fetch_one(&state.database).await.unwrap();
    let review: i64 = sqlx::query_scalar("SELECT id FROM categories WHERE name='DaRevisionare'")
        .fetch_one(&state.database).await.unwrap();
    assert!(create(&state, "Prova", Some(category_metadata(&[hardware])))
        .await.unwrap().status().is_success());
    sqlx::query("CREATE TRIGGER fail_categories BEFORE INSERT ON page_revision_categories
        BEGIN SELECT RAISE(ABORT, 'category snapshot failure'); END")
        .execute(&state.database).await.unwrap();
    let token = lease(&state, 1, 1, 1).await;
    assert!(matches!(save(&state, 1, 1, 1, &token, "Testo alterato",
        Some(category_metadata(&[review]))).await, Err(AppError::Internal(_))));
    assert_eq!(current_number(&state, 1).await, 1);
    assert_eq!(category_ids(&current_metadata(&state, 1).await), vec![hardware]);
    assert_current_render(&state, 1).await;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT markdown FROM pages WHERE id=1")
        .fetch_one(&state.database).await.unwrap(), "Testo invariato");
    sqlx::query("DROP TRIGGER fail_categories").execute(&state.database).await.unwrap();
    // Exactly the same token still works after rollback.
    assert!(save(&state, 1, 1, 1, &token, "Testo invariato",
        Some(category_metadata(&[review]))).await.unwrap().status().is_success());

    let mut tx = state.database.begin().await.unwrap();
    crate::revision_store::record_attachment_change(&mut tx, 1, 1, "Allegato").await.unwrap();
    sqlx::query("UPDATE pages SET path='ProvaRinominata' WHERE id=1").execute(&mut *tx).await.unwrap();
    crate::revision_store::record_page_rename(&mut tx, 1, 2, "Prova", "ProvaRinominata").await.unwrap();
    sqlx::query("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP WHERE id=1").execute(&mut *tx).await.unwrap();
    crate::revision_store::record_page_lifecycle_change(&mut tx, 1, 2, true, None).await.unwrap();
    sqlx::query("UPDATE pages SET trashed_at=NULL WHERE id=1").execute(&mut *tx).await.unwrap();
    crate::revision_store::record_page_lifecycle_change(&mut tx, 1, 2, false, None).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(current_number(&state, 1).await, 6);
    for number in 2..=6 {
        assert_eq!(category_ids(&historical_metadata(&state, 1, number).await), vec![review]);
    }
    assert_eq!(category_ids(&historical_metadata(&state, 1, 1).await), vec![hardware]);
}

#[tokio::test]
async fn category_catalog_public_views_and_privileged_mutations() {
    use super::categories;
    let state = fixture().await;
    let admin = headers(2);
    let standard = headers(1);
    let csrf = auth::category_form_token(&admin, 0).unwrap();
    let create_values = json!({"name":"Unità video", "category_group":"guide", "csrf":csrf});

    assert_eq!(categories::manage(State(state.clone()), HeaderMap::new()).await.unwrap().status(), StatusCode::SEE_OTHER);
    assert_eq!(categories::manage(State(state.clone()), standard.clone()).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(categories::create(State(state.clone()), standard.clone(),
        Form(serde_json::from_value(create_values.clone()).unwrap())).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(categories::create(State(state.clone()), admin.clone(),
        Form(serde_json::from_value(create_values).unwrap())).await.unwrap().status(), StatusCode::SEE_OTHER);
    let cid: i64 = sqlx::query_scalar("SELECT id FROM categories WHERE name='Unità video'")
        .fetch_one(&state.database).await.unwrap();

    let duplicate = json!({"name":"UNITÀ VIDEO", "category_group":"servizio",
        "csrf":auth::category_form_token(&admin, 0).unwrap()});
    assert!(matches!(categories::create(State(state.clone()), admin.clone(),
        Form(serde_json::from_value(duplicate).unwrap())).await, Err(AppError::Conflict(_))));
    assert!(create(&state, "Prova", Some(category_metadata(&[cid]))).await.unwrap().status().is_success());
    assert!(create(&state, "Cestinata", Some(category_metadata(&[cid]))).await.unwrap().status().is_success());
    sqlx::query("UPDATE pages SET trashed_at=CURRENT_TIMESTAMP WHERE path='Cestinata'")
        .execute(&state.database).await.unwrap();

    let public = html(categories::index(State(state.clone()), HeaderMap::new()).await.unwrap()).await;
    assert!(public.contains("Unit%C3%A0%20video"));
    assert!(public.contains("Comunità"));
    assert!(!public.contains("Gestione categorie"));
    let list = html(categories::view(State(state.clone()), Path("UNITÀ VIDEO".into()),
        HeaderMap::new()).await.unwrap()).await;
    assert!(list.contains(">Prova</a>"));
    assert!(!list.contains(">Cestinata</a>"));
    assert!(list.contains("1 pagina"));

    let page = html(pages::view_page(State(state.clone()), Path("Prova".into()), HeaderMap::new()).await.unwrap()).await;
    assert!(page.contains("Unit%C3%A0%20video") && page.contains(">Unità video</a>"));
    let management = html(categories::manage(State(state.clone()), admin.clone()).await.unwrap()).await;
    assert!(management.contains("Pagine attive") && management.contains("Cestinate") && management.contains("Revisioni"));
    let form = html(categories::edit_form(State(state.clone()), Path(cid), admin.clone()).await.unwrap()).await;
    assert!(form.contains("non può essere eliminata"));

    let expected = json!({"expected_name":"Unità video", "expected_group":"guide",
        "csrf":auth::category_form_token(&admin, cid).unwrap()});
    assert!(matches!(categories::remove(State(state.clone()), Path(cid), admin.clone(),
        Form(serde_json::from_value(expected.clone()).unwrap())).await, Err(AppError::Conflict(_))));
    let mut renamed = expected;
    renamed["name"] = json!("Unità audio");
    renamed["category_group"] = json!("servizio");
    assert_eq!(categories::update(State(state.clone()), Path(cid), admin.clone(),
        Form(serde_json::from_value(renamed.clone()).unwrap())).await.unwrap().status(), StatusCode::SEE_OTHER);
    assert!(matches!(categories::update(State(state.clone()), Path(cid), admin.clone(),
        Form(serde_json::from_value(renamed).unwrap())).await, Err(AppError::Conflict(_))));
    assert_eq!(current_number(&state, 1).await, 1);
    assert_eq!(category_ids(&historical_metadata(&state, 1, 1).await), vec![cid]);
    assert_eq!(historical_metadata(&state, 1, 1).await.categories()[0].name, "Unità audio");
    assert!(matches!(categories::view(State(state.clone()), Path("Unità video".into()),
        HeaderMap::new()).await, Err(AppError::NotFound(_))));
}

#[tokio::test]
async fn hidden_content_never_reaches_public_page_or_history_templates() {
    let state = fixture().await;
    assert!(create(&state, "Prova", Some(metadata(&["24.04"], "https://forum.ubuntu-it.org/viewtopic.php?t=620826")))
        .await.unwrap().status().is_success());
    let token = lease(&state, 1, 1, 1).await;
    assert!(save(&state, 1, 1, 1, &token, "HiddenMarkdownMarker", None).await.unwrap().status().is_success());
    sqlx::query("UPDATE pages SET is_hidden=1,html='<p>HiddenHtmlMarker</p>',
        toc_html='<p>HiddenTocMarker</p>',render_version=? WHERE id=1")
        .bind(crate::render_cache::RENDER_VERSION).execute(&state.database).await.unwrap();
    let before = cached_render(&state, 1).await;
    for session in [HeaderMap::new(), headers(1)] {
        let response = pages::view_page(State(state.clone()), Path("Prova".into()), session.clone()).await.unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = html(response).await;
        assert!(body.contains("Contenuto temporaneamente riservato"));
        for marker in ["HiddenMarkdownMarker","HiddenHtmlMarker","HiddenTocMarker","620826"] {
            assert!(!body.contains(marker));
        }
        let history = html(pages::view_history(State(state.clone()), Path("Prova".into()), session.clone())
            .await.unwrap()).await;
        assert!(history.contains("Contenuto temporaneamente riservato"));
        assert!(!history.contains("Prima revisione"));
        assert!(!history.contains("Confronta revisioni"));
        let source = pages::view_source(State(state.clone()), Path("Prova".into()), session.clone()).await.unwrap();
        assert_eq!(source.status(), StatusCode::FORBIDDEN);
        assert_eq!(source.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(pages::view_revision(State(state.clone()), Path((1, "Prova".into())), session.clone())
            .await.unwrap().status(), StatusCode::FORBIDDEN);
        let diff = serde_json::from_value(json!({"old":1,"new":2})).unwrap();
        assert_eq!(pages::view_diff(State(state.clone()), Path("Prova".into()), Query(diff), session)
            .await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let staff_or_admin = html(pages::view_page(State(state.clone()), Path("Prova".into()), headers(2)).await.unwrap()).await;
    assert!(staff_or_admin.contains("HiddenHtmlMarker") && staff_or_admin.contains("HiddenTocMarker"));
    assert!(staff_or_admin.contains("Mostra contenuto"));
    assert_eq!(cached_render(&state, 1).await, before);
    sqlx::query("UPDATE pages SET html=NULL,toc_html=NULL,render_version=NULL WHERE id=1")
        .execute(&state.database).await.unwrap();
    let public = html(pages::view_page(State(state.clone()), Path("Prova".into()), HeaderMap::new()).await.unwrap()).await;
    assert!(!public.contains("HiddenMarkdownMarker"));
    sqlx::query("UPDATE users SET role='staff' WHERE id=2").execute(&state.database).await.unwrap();
    sqlx::query("UPDATE wiki_moderation_settings SET emergency_level=3").execute(&state.database).await.unwrap();
    let staff = html(pages::view_page(State(state.clone()), Path("Prova".into()), headers(2)).await.unwrap()).await;
    assert!(staff.contains("HiddenMarkdownMarker"));
    assert!(!staff.contains("Mostra contenuto</a>"));
    assert_eq!(editing::show_edit_form(State(state.clone()), Path("Prova".into()), headers(2))
        .await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(cached_render(&state, 1).await, (None, None, None));
}
