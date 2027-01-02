use axum::{
    extract::{Form, Path, Query, State},
    response::{Html, IntoResponse, Response},
    Json,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Redirect,
};
use serde::{Deserialize, Serialize};
use tera::Context;

use crate::app_state::AppState;
use crate::routes::auth::{contribution_forbidden, contribution_session, current_user, current_user_on, restore_form_token, CurrentUser, UserRole};
use crate::error::AppError;
use crate::edit_locks;
use crate::markdown::render_markdown;
use crate::render_cache::{PreparedRender, RENDER_VERSION};
use crate::page_path::{encoded_page_url, normalize_page_path, normalize_writable_page_path, page_title_from_path};
use super::redirects;
use crate::{page_categories, page_metadata::{self, MetadataInput}, revision_store};

pub const HOME_PAGE_PATH: &str = "Documentazione";

pub type AppResult = Result<Response, AppError>;

/// JSON submitted by the editor: path, optional title, original Markdown and revision comment.
/// Rendered HTML and page protection are server-controlled.
#[derive(Deserialize)]
pub struct SavePagePayload {
    pub path: String,
    pub markdown: String,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub metadata: Option<MetadataInput>,
}

#[derive(Serialize)]
pub struct SavePageResponse {
    pub redirect_url: String,
}

/// Public identity, effective ACL and lifecycle information. Free-text
/// lifecycle reasons are returned only when the viewer may read the content.
#[derive(sqlx::FromRow)]
struct PageAccess {
    id: i64,
    title: String,
    is_hidden: bool,
    is_protected: bool,
    write_restricted: i64,
    trashed_at: Option<String>,
    trash_reason: Option<String>,
}

const PAGE_ACCESS_SQL: &str = "
    SELECT id, title, is_hidden, is_protected, effective_write_restricted AS write_restricted,
           trashed_at, CASE WHEN is_hidden=0 OR ?2 THEN trash_reason END AS trash_reason
    FROM pages WHERE path=?1";

async fn page_access(
    connection: &mut sqlx::SqliteConnection, path: &str, privileged: bool,
) -> Result<Option<PageAccess>, AppError> {
    Ok(sqlx::query_as::<_, PageAccess>(PAGE_ACCESS_SQL)
        .bind(path).bind(privileged).fetch_optional(connection).await?)
}

impl PageAccess {
    fn restricted(&self, user: Option<&CurrentUser>) -> bool {
        self.is_hidden && !can_read_hidden(user)
    }

    fn insert_actions(&self, context: &mut Context, path: &str, user: Option<&CurrentUser>) {
        context.insert("is_hidden", &self.is_hidden);
        context.insert("content_restricted", &self.restricted(user));
        context.insert("is_protected", &self.is_protected);
        context.insert("page_trashed_at", &self.trashed_at);
        context.insert("page_trash_reason", &self.trash_reason);
        context.insert("page_actions_visible", &true);
        context.insert("can_edit_page", &user.is_some_and(|u| {
            u.can_contribute && can_edit_restricted(u.role, self.write_restricted)
        }));
        let manage = user.is_some_and(|u| u.can_contribute && can_edit_protected(u.role));
        context.insert("can_manage_lifecycle", &manage);
        if manage {
            context.insert("visibility_url", &format!("/~visibilita{}", encoded_page_url(path)));
        }
    }
}

/// Only fetch the chosen cached/source representation, after authorization.
#[derive(sqlx::FromRow)]
struct PageContent {
    markdown: Option<String>,
    html: Option<String>,
    toc_html: Option<String>,
}

const PAGE_SOURCE_SQL: &str = "
    SELECT markdown, NULL AS html, NULL AS toc_html FROM pages
    WHERE id=?1 AND (is_hidden=0 OR ?2)";
const PAGE_CONTENT_SQL: &str = "
    SELECT CASE WHEN render_version = ?1 AND html IS NOT NULL AND toc_html IS NOT NULL
                THEN NULL ELSE markdown END AS markdown,
           CASE WHEN render_version = ?1 AND html IS NOT NULL AND toc_html IS NOT NULL
                THEN html END AS html,
           CASE WHEN render_version = ?1 AND html IS NOT NULL AND toc_html IS NOT NULL
                THEN toc_html END AS toc_html
    FROM pages WHERE id=?2 AND (is_hidden=0 OR ?3)";

/// Reading is not a contribution: emergency level 3 still permits staff
/// to read hidden content, unless maintenance or their session excludes them.
pub(super) fn can_read_hidden(user: Option<&CurrentUser>) -> bool {
    user.is_some_and(|u| can_edit_protected(u.role))
}

fn content_forbidden() -> Response {
    redirects::no_store((StatusCode::FORBIDDEN, "Contenuto temporaneamente riservato.").into_response())
}

#[derive(Serialize)]
pub struct BreadcrumbItem {
    pub label: String,
    pub href: String,
}

/// Renders the wiki home page.
pub async fn view_home(
    State(state): State<std::sync::Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult {
    view_page_by_path(&state, HOME_PAGE_PATH, &headers, false).await
}

/// Resolves and renders a wiki page by path.
pub async fn view_page(
    State(state): State<std::sync::Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
) -> AppResult {
    let path = normalize_page_path(&raw_path)
        .map_err(|error| AppError::BadRequest(error.to_string()))?;

    view_page_by_path(&state, &path, &headers, false).await
}

/// Shows the original Markdown without interpreting it as HTML.
pub async fn view_source(
    State(state): State<std::sync::Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
) -> AppResult {
    let path = normalize_page_path(&raw_path)
        .map_err(|error| AppError::BadRequest(error.to_string()))?;
    view_page_by_path(&state, &path, &headers, true).await
}

/// Metadata needed by the history table; Markdown is not loaded here.
#[derive(sqlx::FromRow, Serialize)]
struct RevisionSummary {
    revision_number: i64,
    author: Option<String>,
    created_at: String,
    comment: Option<String>,
    revision_kind: String,
}

/// Metadata for the global recent changes list; no Markdown is loaded.
#[derive(sqlx::FromRow, Serialize)]
struct RecentChange {
    path: String,
    revision_number: i64,
    author: Option<String>,
    created_at: String,
    comment: Option<String>,
    revision_kind: String,
    content_restricted: bool,
}

const RECENT_CHANGES_SQL: &str = "
    SELECT p.path, r.revision_number, u.nickname AS author, r.created_at,
           CASE WHEN p.is_hidden=0 OR ?1 THEN r.comment END AS comment, r.revision_kind,
           (p.is_hidden <> 0 AND NOT ?1) AS content_restricted
    FROM page_revisions r
    JOIN pages p ON p.id = r.page_id
    LEFT JOIN users u ON u.id = r.author_id
    ORDER BY r.created_at DESC, r.id DESC
    LIMIT 50";

const HISTORY_SQL: &str = "
    SELECT r.revision_number, u.nickname AS author, r.created_at,
           CASE WHEN p.is_hidden=0 OR ?2 THEN r.comment END AS comment, r.revision_kind
    FROM page_revisions r JOIN pages p ON p.id=r.page_id
    LEFT JOIN users u ON u.id = r.author_id
    WHERE r.page_id = ?1
    ORDER BY r.revision_number DESC";

/// Shows the latest saved revisions across all public pages.
pub async fn view_recent_changes(
    State(state): State<std::sync::Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, &headers).await?;
    let changes = sqlx::query_as::<_, RecentChange>(RECENT_CHANGES_SQL)
        .bind(can_read_hidden(user.as_ref()))
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut context = Context::new();
    insert_navigation_context(&mut context, user.as_ref());
    context.insert("changes", &changes);
    context.insert("show_recent_changes", &true);
    render_template(&state, "page_recent_changes.html", context).await
}

/// Lists revisions of a public page, newest first.
pub async fn view_history(
    State(state): State<std::sync::Arc<AppState>>,
    Path(raw_path): Path<String>,
    headers: HeaderMap,
) -> AppResult {
    let path = normalize_page_path(&raw_path)
        .map_err(|error| AppError::BadRequest(error.to_string()))?;

    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, &headers).await?;
    let privileged = can_read_hidden(user.as_ref());
    let Some(page) = page_access(&mut tx, &path, privileged).await? else {
        return Err(AppError::NotFound(format!("La pagina /{path} non esiste.")));
    };
    let restricted = page.restricted(user.as_ref());
    let revisions = sqlx::query_as::<_, RevisionSummary>(HISTORY_SQL)
        .bind(page.id).bind(privileged)
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut context = page_view_context(&path, &page.title, "", "");
    insert_navigation_context(&mut context, user.as_ref());
    page.insert_actions(&mut context, &path, user.as_ref());
    context.insert("show_history", &true);
    context.insert("revisions", &revisions);
    if !restricted && revisions.len() >= 2 {
        context.insert("diff_old", &revisions[1].revision_number);
        context.insert("diff_new", &revisions[0].revision_number);
    }
    render_template(&state, "page_history.html", context).await
}

/// A saved snapshot and its metadata, independent of the current page content.
#[derive(sqlx::FromRow, Serialize)]
struct RevisionRow {
    id: i64,
    title: String,
    markdown: String,
    revision_number: i64,
    author: Option<String>,
    created_at: String,
    comment: Option<String>,
    revision_kind: String,
    current_revision: i64,
    write_restricted: i64,
    trashed_at: Option<String>,
    trash_reason: Option<String>,
}

const REVISION_CONTENT_SQL: &str = "SELECT r.id, r.title, r.markdown, r.revision_number, u.nickname AS author,
                r.created_at, r.comment, r.revision_kind,
                (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = p.id) AS current_revision,
                p.effective_write_restricted AS write_restricted, p.trashed_at, p.trash_reason
         FROM pages p
         JOIN page_revisions r ON r.page_id = p.id
         LEFT JOIN users u ON u.id = r.author_id
         WHERE p.path = ?1 AND r.revision_number = ?2 AND (p.is_hidden=0 OR ?3)";

/// Renders a numbered revision without offering editing actions.
pub async fn view_revision(
    State(state): State<std::sync::Arc<AppState>>,
    Path((number, raw_path)): Path<(i64, String)>,
    headers: HeaderMap,
) -> AppResult {
    let path = normalize_page_path(&raw_path)
        .map_err(|error| AppError::BadRequest(error.to_string()))?;

    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, &headers).await?;
    let Some(page) = page_access(&mut tx, &path, can_read_hidden(user.as_ref())).await? else {
        return Err(AppError::NotFound(format!("La pagina /{path} non esiste.")));
    };
    if page.restricted(user.as_ref()) {
        return Ok(content_forbidden());
    }
    let revision = sqlx::query_as::<_, RevisionRow>(REVISION_CONTENT_SQL)
    .bind(&path)
    .bind(number)
    .bind(can_read_hidden(user.as_ref()))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(revision) = revision else {
        return Err(AppError::NotFound(format!(
            "La revisione {} della pagina /{} non esiste.", number, path
        )));
    };

    let metadata = page_metadata::load_revision(&mut tx, revision.id).await?;
    tx.commit().await?;

    let rendered = render_markdown(&revision.markdown)?;
    let mut context = page_view_context(&path, &revision.title, &rendered.html, &rendered.toc_html);
    insert_navigation_context(&mut context, user.as_ref());
    if revision.revision_number < revision.current_revision && user.as_ref().is_some_and(|u| {
        u.can_contribute && can_edit_restricted(u.role, revision.write_restricted)
    }) {
        context.insert("restore_url", &format!("/~ripristina/{number}/{path}"));
    }
    context.insert("page_trashed_at", &revision.trashed_at);
    context.insert("page_trash_reason", &revision.trash_reason);
    context.insert("show_revision", &true);
    context.insert("is_hidden", &page.is_hidden);
    context.insert("revision", &revision);
    context.insert("page_metadata", &metadata.view());
    context.insert("page_categories", &page_categories::links(metadata.categories()));
    render_template(&state, "page_view.html", context).await
}

/// Confirmation fields are checked again on submission.
#[derive(Deserialize)]
pub struct RestoreForm {
    expected_revision: i64,
    page_id: i64,
    csrf: String,
    #[serde(default)]
    comment: String,
}

#[derive(Deserialize)]
pub struct RestoreQuery {
    changed: Option<u8>,
}

pub async fn show_restore_form(
    State(state): State<std::sync::Arc<AppState>>,
    Path((number, raw_path)): Path<(i64, String)>,
    Query(query): Query<RestoreQuery>,
    headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, &headers).await? else {
        return Ok(Redirect::to("/~login").into_response());
    };
    let path = normalize_page_path(&raw_path)
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let row = sqlx::query_as::<_, (i64, String, i64, i64)>(
        "SELECT p.id, p.title, p.effective_write_restricted,
                (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = p.id)
         FROM pages p JOIN page_revisions r ON r.page_id = p.id
         WHERE p.path = ? AND r.revision_number = ?",
    ).bind(&path).bind(number).fetch_optional(&mut *tx).await?;
    let Some((page_id, title, protection, current)) = row else {
        return Err(AppError::NotFound("Pagina o revisione non trovata.".into()));
    };
    if !user.can_contribute { return Ok(contribution_forbidden()); }
    if !can_edit_restricted(user.role, protection) {
        return Ok((StatusCode::FORBIDDEN, "Non hai i permessi per modificare questa pagina.").into_response());
    }
    if let Some(lock) = edit_locks::active_lock(&mut tx, page_id).await? {
        return Ok((StatusCode::CONFLICT, format!("Pagina in modifica da {}. Riprova più tardi.", lock.nickname)).into_response());
    }
    tx.commit().await?;
    if number >= current {
        return Ok(Redirect::to(&format!("/~storico/{path}")).into_response());
    }
    let mut context = page_view_context(&path, &title, "", "");
    insert_navigation_context(&mut context, Some(&user));
    context.insert("show_restore", &true);
    context.insert("restore_changed", &(query.changed == Some(1)));
    context.insert("number", &number);
    context.insert("current_revision", &current);
    context.insert("page_id", &page_id);
    context.insert("csrf", &restore_form_token(&headers).ok_or_else(|| AppError::BadRequest("Sessione non valida.".into()))?);
    context.insert("restore_url", &format!("/~ripristina/{number}/{path}"));
    context.insert("revision_url", &format!("/~revisione/{number}/{path}"));
    render_template(&state, "page_restore.html", context).await
}

/// Restore a snapshot atomically, without changing historical rows.
pub async fn restore_revision(
    State(state): State<std::sync::Arc<AppState>>,
    Path((number, raw_path)): Path<(i64, String)>,
    headers: HeaderMap,
    Form(form): Form<RestoreForm>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login.").into_response());
    };
    if restore_form_token(&headers).as_deref() != Some(form.csrf.as_str()) {
        return Ok((StatusCode::FORBIDDEN, "Conferma non valida. Riapri la pagina di ripristino.").into_response());
    }
    let path = normalize_page_path(&raw_path)
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let automatic = format!("Ripristinata la revisione {number}");
    let comment = normalize_revision_comment(&form.comment)?.unwrap_or(&automatic);
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(contribution_forbidden());
    }
    // Guard the page identity, revision and ACL under the same write transaction.
    let guarded = sqlx::query_scalar::<_, i64>(RESTORE_GUARD_SQL)
        .bind(&path).bind(form.page_id).bind(user.id)
        .bind(form.expected_revision).bind(number)
        .fetch_optional(&mut *tx).await?;
    if let Some(id) = guarded {
        let (revision_id, title, markdown) = sqlx::query_as::<_, (i64, String, String)>(
            "SELECT id, title, markdown FROM page_revisions
             WHERE page_id = ? AND revision_number = ?",
        ).bind(id).bind(number).fetch_one(&mut *tx).await?;
        let metadata = page_metadata::load_revision(&mut tx, revision_id).await?;
        // The authorized historical source was read under the write guard.
        // A metadata-only restoration can reuse the existing valid cache.
        revision_store::update_snapshot(
            &mut tx, revision_store::SnapshotUpdate {
                page_id: id,
                title: Some(&title),
                markdown: &markdown,
                prepared: None,
                metadata: Some(&metadata),
                author_id: user.id,
                comment: Some(comment),
            },
        ).await?;
    } else {
        let row = sqlx::query_as::<_, (i64, i64, bool)>(
            "SELECT p.id,
                    (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = p.id),
                    EXISTS (SELECT 1 FROM users u WHERE u.id = ?
                            AND (p.effective_write_restricted = 0 OR u.role IN ('staff', 'admin')))
             FROM pages p JOIN page_revisions r ON r.page_id = p.id
             WHERE p.path = ? AND r.revision_number = ?",
        ).bind(user.id).bind(&path).bind(number).fetch_optional(&mut *tx).await?;
        let Some((id, current, permitted)) = row else {
            return Err(AppError::NotFound("Pagina o revisione non trovata.".into()));
        };
        if !permitted {
            return Ok((StatusCode::FORBIDDEN, "Non hai i permessi per modificare questa pagina.").into_response());
        }
        if id != form.page_id || current != form.expected_revision {
            tx.rollback().await?;
            return Ok(Redirect::to(&format!("/~ripristina/{number}/{path}?changed=1")).into_response());
        }
        if let Some(lock) = edit_locks::active_lock(&mut tx, id).await? {
            return Ok((StatusCode::CONFLICT, format!("Pagina in modifica da {}. Riprova più tardi.", lock.nickname)).into_response());
        }
        return Err(AppError::BadRequest("Ripristino non valido.".into()));
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/~storico/{path}")).into_response())
}

const RESTORE_GUARD_SQL: &str = "UPDATE pages SET updated_at = updated_at
    WHERE path = ? AND id = ?
    AND EXISTS (
        SELECT 1 FROM users u WHERE u.id = ?
        AND (pages.effective_write_restricted = 0 OR u.role IN ('staff', 'admin'))
    )
    AND (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = pages.id) = ?
    AND NOT EXISTS (SELECT 1 FROM page_edit_locks WHERE page_id = pages.id AND expires_at > CURRENT_TIMESTAMP)
    AND EXISTS (SELECT 1 FROM page_revisions WHERE page_id = pages.id AND revision_number = ?)
    RETURNING id";

#[derive(Deserialize)]
pub struct DiffQuery {
    old: i64,
    new: i64,
}

#[derive(Serialize)]
struct DiffLine {
    kind: &'static str,
    sign: &'static str,
    old_number: Option<usize>,
    new_number: Option<usize>,
    text: String,
}

/// Compare raw Markdown, preserving whitespace and line endings.
fn diff_lines(old: &str, new: &str) -> Vec<DiffLine> {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old, new);
    diff.iter_all_changes().map(|change| {
        let (kind, sign) = match change.tag() {
            ChangeTag::Delete => ("removed", "-"),
            ChangeTag::Insert => ("added", "+"),
            ChangeTag::Equal => ("equal", " "),
        };
        DiffLine {
            kind, sign,
            old_number: change.old_index().map(|i| i + 1),
            new_number: change.new_index().map(|i| i + 1),
            text: change.value().trim_end_matches(['\r', '\n']).to_string(),
        }
    }).collect()
}

const DIFF_CONTENT_SQL: &str = "SELECT r.id, r.title, r.markdown FROM page_revisions r
         JOIN pages p ON p.id = r.page_id
         WHERE p.path = ?1 AND r.revision_number IN (?2, ?3) AND (p.is_hidden=0 OR ?4)
         ORDER BY r.revision_number";

/// Compare two snapshots of the same public page.
pub async fn view_diff(
    State(state): State<std::sync::Arc<AppState>>,
    Path(raw_path): Path<String>,
    Query(query): Query<DiffQuery>,
    headers: HeaderMap,
) -> AppResult {
    let path = normalize_page_path(&raw_path)
        .map_err(|error| AppError::BadRequest(error.to_string()))?;
    if query.old <= 0 || query.new <= query.old {
        return Err(AppError::BadRequest("Seleziona due revisioni distinte in ordine cronologico.".into()));
    }
    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, &headers).await?;
    let Some(page) = page_access(&mut tx, &path, can_read_hidden(user.as_ref())).await? else {
        return Err(AppError::NotFound(format!("La pagina /{path} non esiste.")));
    };
    if page.restricted(user.as_ref()) {
        return Ok(content_forbidden());
    }
    let rows = sqlx::query_as::<_, (i64, String, String)>(DIFF_CONTENT_SQL)
        .bind(&path).bind(query.old).bind(query.new).bind(can_read_hidden(user.as_ref()))
        .fetch_all(&mut *tx).await?;
    let [old, new] = rows.as_slice() else {
        return Err(AppError::NotFound("Pagina o revisione non trovata.".into()));
    };
    // Bound the work and keep CPU-intensive comparison off the async executor.
    if old.2.len().saturating_add(new.2.len()) > 1_000_000 {
        return Err(AppError::BadRequest("Revisioni troppo grandi per il confronto.".into()));
    }
    let old_metadata = page_metadata::load_revision(&mut tx, old.0).await?;
    let new_metadata = page_metadata::load_revision(&mut tx, new.0).await?;
    tx.commit().await?;
    let old_text = old.2.clone();
    let new_text = new.2.clone();
    let lines = tokio::task::spawn_blocking(move || diff_lines(&old_text, &new_text))
        .await.map_err(|e| AppError::Internal(e.to_string()))?;
    let mut context = page_view_context(&path, &new.1, "", "");
    insert_navigation_context(&mut context, user.as_ref());
    context.insert("show_diff", &true);
    context.insert("is_hidden", &page.is_hidden);
    context.insert("old_number", &query.old);
    context.insert("new_number", &query.new);
    context.insert("old_title", &old.1);
    context.insert("new_title", &new.1);
    context.insert("same_markdown", &(old.2 == new.2));
    context.insert("lines", &lines);
    context.insert("old_metadata", &old_metadata.view());
    context.insert("new_metadata", &new_metadata.view());
    context.insert("versions_changed", &(old_metadata.versions() != new_metadata.versions()));
    context.insert("forum_changed", &(old_metadata.forum_topic_id() != new_metadata.forum_topic_id()));
    let added_categories: Vec<_> = new_metadata.categories().iter()
        .filter(|c| !old_metadata.categories().iter().any(|old| old.id == c.id))
        .map(|c| c.name.as_str()).collect();
    let removed_categories: Vec<_> = old_metadata.categories().iter()
        .filter(|c| !new_metadata.categories().iter().any(|new| new.id == c.id))
        .map(|c| c.name.as_str()).collect();
    context.insert("categories_added", &added_categories);
    context.insert("categories_removed", &removed_categories);
    render_template(&state, "page_diff.html", context).await
}

#[cfg(test)]
mod diff_tests {
    use super::diff_lines;
    #[test]
    fn comparison_preserves_numbers_and_indentation() {
        let lines = diff_lines("a\n  b\n", "a\n  c\n");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].old_number, Some(1));
        assert_eq!(lines[1].kind, "removed");
        assert_eq!(lines[1].text, "  b");
        assert_eq!(lines[2].kind, "added");
        assert_eq!(lines[2].new_number, Some(2));
    }
}

/// Both views share page lookup, navigation and permission checks.
async fn view_page_by_path(
    state: &AppState,
    path: &str,
    headers: &HeaderMap,
    show_source: bool,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, headers).await?;
    let Some(page) = page_access(&mut tx, path, can_read_hidden(user.as_ref())).await? else {
        // Only ordinary page requests follow aliases. Editor, attachment and
        // revision endpoints require a real canonical page path.
        if !show_source && let Some(target) = redirects::resolve(&mut tx, path).await? {
            tx.commit().await?;
            return Ok(redirects::page_redirect(&target));
        }
        return Err(AppError::NotFound(format!("La pagina /{path} non esiste.")));
    };
    let restricted = page.restricted(user.as_ref());
    if restricted && show_source {
        return Ok(content_forbidden());
    }
    // Never fetch the hidden Markdown, HTML, TOC or guide metadata for an
    // unauthorized reader. The categories are explicitly public.
    let content = if restricted {
        None
    } else if show_source {
        Some(sqlx::query_as::<_, PageContent>(PAGE_SOURCE_SQL)
            .bind(page.id).bind(can_read_hidden(user.as_ref())).fetch_one(&mut *tx).await?)
    } else {
        Some(sqlx::query_as::<_, PageContent>(PAGE_CONTENT_SQL)
            .bind(RENDER_VERSION).bind(page.id).bind(can_read_hidden(user.as_ref())).fetch_one(&mut *tx).await?)
    };
    let public_categories = if restricted {
        Some(page_categories::load_current(&mut tx, page.id).await?)
    } else {
        None
    };
    let metadata = if show_source || restricted {
        None
    } else {
        Some(page_metadata::load_current(&mut tx, page.id).await?)
    };
    // Only pages with selected versions need the support catalog. Read it
    // within the same transaction, before doing Markdown rendering.
    let guide = match metadata.as_ref() {
        Some(metadata) if !metadata.versions().is_empty() => {
            let catalog = page_metadata::load_catalog(&mut tx).await?;
            Some(metadata.guide_presentation(&catalog))
        }
        Some(metadata) => Some(metadata.guide_presentation(&[])),
        None => None,
    };
    tx.commit().await?;

    // Source view bypasses the parser; Tera escapes the original text.
    // The persistent cache contains only server-generated, sanitized output.
    // On a miss, use the same renderer as on save, outside the transaction.
    let mut context = if let Some(content) = content {
        match (show_source, content.markdown.as_deref(), content.html.as_deref(), content.toc_html.as_deref()) {
            (true, Some(markdown), None, None) => {
                let mut context = page_view_context(path, &page.title, "", "");
                context.insert("markdown", &markdown);
                context
            }
            (false, None, Some(html), Some(toc_html)) => {
                page_view_context(path, &page.title, html, toc_html)
            }
            (false, Some(markdown), None, None) => {
                let rendered = render_markdown(markdown)?;
                page_view_context(path, &page.title, &rendered.html, &rendered.toc_html)
            }
            _ => return Err(AppError::Internal("Stato del contenuto della pagina non valido.".into())),
        }
    } else {
        page_view_context(path, &page.title, "", "")
    };
    if let Some(categories) = public_categories {
        context.insert("page_categories", &page_categories::links(&categories));
    }
    if let (Some(metadata), Some(guide)) = (metadata, guide) {
        context.insert("page_categories", &page_categories::links(metadata.categories()));
        // Historical revisions retain their dedicated snapshot notice.
        if !metadata.versions().is_empty() || metadata.forum_topic_id().is_some() {
            context.insert("guide", &guide);
            context.insert("page_metadata", &metadata.view());
        }
    }
    context.insert("show_source", &show_source);
    if !show_source && page.trashed_at.is_none() {
        context.insert("subpages_url", &super::search::subpages_url(path));
    }
    insert_navigation_context(&mut context, user.as_ref());
    page.insert_actions(&mut context, path, user.as_ref());

    render_template(state, if show_source { "page_source.html" } else { "page_view.html" }, context).await
}

/// Shows the creation editor to authenticated users.
pub async fn show_create_form(
    State(state): State<std::sync::Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult {
    let mut tx = state.database.begin().await?;
    let Some(user) = current_user_on(&mut tx, &headers).await? else {
        return Ok(Redirect::to("/~login").into_response());
    };
    if !user.can_contribute { return Ok(contribution_forbidden()); }
    let editor_metadata = page_metadata::EditorMetadata::load(
        &mut tx, &page_metadata::PageMetadata::default(),
    ).await?;
    let recent_comments = revision_store::recent_comments(&mut tx, user.id).await?;
    tx.commit().await?;
    let mut context = page_editor_context(
        "Crea nuova pagina",
        "create",
        "",
        "",
    );
    context.insert("editor_metadata", &editor_metadata);
    context.insert("recent_comments", &recent_comments);
    insert_navigation_context(&mut context, Some(&user));

    let mut response = render_template(&state, "page_editor.html", context).await?;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Creates a page after checking authentication.
pub async fn create_page(
    State(state): State<std::sync::Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<SavePagePayload>,
) -> AppResult {
    let Some(user) = current_user(&state, &headers).await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Devi effettuare il login per creare pagine.").into_response());
    };
    // Early denial avoids rendering untrusted submissions during an emergency.
    // The transactional check below remains authoritative.
    if !user.can_contribute { return Ok(contribution_forbidden()); }
    let path = normalize_writable_page_path(&payload.path)
        .map_err(|error| AppError::BadRequest(error.to_string()))?;

    let comment = normalize_revision_comment(&payload.comment)?;
    let title = normalize_custom_title(payload.custom_title.as_deref().unwrap_or_default(), &path)?;
    let prepared = PreparedRender::new(&payload.markdown)?;

    // The page, its rendering and its first revision must be committed together.
    let mut tx = state.database.begin_with("BEGIN IMMEDIATE").await?;
    if !contribution_session(&mut tx, &headers, user.id).await? {
        return Ok(contribution_forbidden());
    }
    if redirects::alias_exists(&mut tx, &path).await? {
        return Err(AppError::Conflict(format!("Il percorso /{path} è occupato da un redirect.")));
    }
    let result = sqlx::query(
        "INSERT INTO pages (id, path, title, markdown, html, toc_html, render_version)
         VALUES (
            MAX(COALESCE((SELECT MAX(id) FROM pages),0),
                COALESCE((SELECT MAX(id) FROM retired_page_ids),0),0) + 1,
            ?, ?, ?, ?, ?, ?
         )",
    )
    .bind(&path)
    .bind(&title)
    .bind(prepared.markdown())
    .bind(prepared.html())
    .bind(prepared.toc_html())
    .bind(RENDER_VERSION)
    .execute(&mut *tx)
    .await;

    match result {
        Ok(result) => {
            let page_id = result.last_insert_rowid();
            if let Some(input) = payload.metadata.as_ref() {
                let metadata = input.validate(&mut tx, None).await?;
                page_metadata::replace_current(&mut tx, page_id, &metadata).await?;
            }
            prepared.sync_attachment_references(&mut tx, page_id).await?;
            revision_store::append_revision(&mut tx, page_id, user.id, comment).await?;
            tx.commit().await?;
            Ok(Json(SavePageResponse { redirect_url: format!("/{path}") }).into_response())
        }

        Err(error) => {
            if is_unique_constraint_error(&error) {
                return Err(AppError::Conflict(format!(
                    "La pagina /{} esiste già.",
                    path
                )));
            }

            Err(AppError::Internal(error.to_string()))
        }
    }
}

/// A blank custom title selects the last path segment. Titles are plain text.
pub(super) fn normalize_custom_title(raw_title: &str, path: &str) -> Result<String, AppError> {
    let title = raw_title.trim();
    if title.is_empty() {
        return Ok(page_title_from_path(path));
    }
    if title.encode_utf16().count() > 250 ||
        title.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        return Err(AppError::BadRequest("Il titolo deve essere su una sola riga e non superare 250 caratteri.".into()));
    }
    Ok(title.to_string())
}

/// Normalizes optional plain-text comments and enforces the limit on the server.
pub(super) fn normalize_revision_comment(comment: &str) -> Result<Option<&str>, AppError> {
    let comment = comment.trim();
    if comment.encode_utf16().count() > 250 || comment.contains('\r') || comment.contains('\n') {
        return Err(AppError::BadRequest("Il commento deve essere su una sola riga e non superare 250 caratteri.".to_string()));
    }
    Ok(if comment.is_empty() { None } else { Some(comment) })
}

/// Detects duplicate page paths reported by SQLite.
fn is_unique_constraint_error(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .map(|database_error| {
            database_error
                .message()
                .contains("UNIQUE constraint failed")
        })
        .unwrap_or(false)
}

/// Builds template data including breadcrumbs.
pub(super) fn page_view_context(
    path: &str,
    title: &str,
    content_html: &str,
    toc_html: &str,
) -> Context {
    let segments: Vec<&str> = path.split('/').collect();

    let breadcrumb = segments
        .iter()
        .scan(String::new(), |accumulator, segment| {
            if accumulator.is_empty() {
                accumulator.push_str(segment);
            } else {
                accumulator.push('/');
                accumulator.push_str(segment);
            }

            Some(BreadcrumbItem {
                label: segment.to_string(),
                href: format!("/{accumulator}"),
            })
        })
        .collect::<Vec<_>>();

    let mut context = Context::new();
    context.insert("title", &title);
    context.insert("path", &path);
    context.insert("breadcrumb", &breadcrumb);
    context.insert("content_html", &content_html);
    context.insert("toc_html", &toc_html);
    context.insert("history_url", &format!("/~storico/{path}"));
    context.insert("source_url", &format!("/~sorgente/{path}"));
    context.insert("attachments_url", &format!("/~allegati/{path}"));
    context.insert("page_url", &format!("/{path}"));
    context.insert("edit_url", &format!("/~modifica/{path}"));
    context.insert("lifecycle_url", &format!("/~stato-pagina/{path}"));
    context.insert("protection_url", &format!("/~protezione/{path}"));
    if path != HOME_PAGE_PATH {
        context.insert("rename_url", &format!("/~rinomina/{path}"));
        context.insert("delete_url", &format!("/~elimina/{path}"));
    }

    context
}

/// Builds the Markdown editor context.
pub(super) fn page_editor_context(
    heading: &str,
    mode: &str,
    path: &str,
    markdown: &str,
) -> Context {
    let mut context = Context::new();
    context.insert("heading", &heading);
    context.insert("mode", &mode);
    context.insert("path", &path);
    context.insert("markdown", &markdown);
    context.insert("custom_title", &"");
    context.insert("default_page_title", &page_title_from_path(path));

    context
}

/// Renders a Tera template as an HTTP response.
pub(super) async fn render_template(
    state: &AppState,
    template_name: &str,
    context: Context,
) -> AppResult {
    let mut connection = state.database.acquire().await?;
    let settings = crate::moderation::site_settings(&mut connection).await?;
    drop(connection);
    render_with_site(state, template_name, context, &settings)
}

/// Render with a previously read settings snapshot (e.g. registration or admin).
pub(super) fn render_with_site(
    state: &AppState,
    template_name: &str,
    mut context: Context,
    settings: &crate::moderation::SiteSettings,
) -> AppResult {
    settings.insert_public_context(&mut context);
    let html = state.tera.render(template_name, &context)?;
    let mut response = Html(html).into_response();
    // HTML may contain content that subsequently becomes hidden, as well as
    // live session navigation. Never store dynamically rendered wiki HTML.
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Staff and administrators may edit pages marked as protected.
pub(super) fn can_edit_protected(role: UserRole) -> bool {
    matches!(role, UserRole::Staff | UserRole::Admin)
}

/// The effective derived database flag covers protection, lifecycle and visibility.
pub(super) fn can_edit_restricted(role: UserRole, write_restricted: i64) -> bool {
    write_restricted == 0 || can_edit_protected(role)
}

#[cfg(test)]
mod permission_tests {
    use super::*;

    #[test]
    fn custom_titles_are_optional_plain_text_and_bounded() {
        let path = "Hardware/Video/Amd";
        assert_eq!(normalize_custom_title("  ", path).unwrap(), "Amd");
        assert_eq!(normalize_custom_title("  Schede video AMD – novità!  ", path).unwrap(), "Schede video AMD – novità!");
        assert!(normalize_custom_title(&"a".repeat(250), path).is_ok());
        assert!(normalize_custom_title(&"a".repeat(251), path).is_err());
        assert!(normalize_custom_title("prima\ndopo", path).is_err());
        assert!(normalize_custom_title("prima\u{2028}dopo", path).is_err());
        assert!(normalize_custom_title(&"🦀".repeat(126), path).is_err());
    }

    #[test]
    fn revision_comments_are_optional_and_bounded() {
        assert_eq!(normalize_revision_comment("  ").unwrap(), None);
        assert_eq!(normalize_revision_comment("  Corretto link  ").unwrap(), Some("Corretto link"));
        assert!(normalize_revision_comment(&"a".repeat(250)).is_ok());
        assert!(normalize_revision_comment(&"a".repeat(251)).is_err());
        assert!(normalize_revision_comment("prima\ndopo").is_err());
        assert!(normalize_revision_comment(&"🦀".repeat(126)).is_err());
    }

    #[test]
    fn only_staff_and_admin_can_edit_protected_pages() {
        assert!(!can_edit_protected(UserRole::User));
        assert!(can_edit_protected(UserRole::Staff));
        assert!(can_edit_protected(UserRole::Admin));
    }
}

#[cfg(test)]
mod breadcrumb_tests {
    use super::*;

    #[test]
    fn creates_breadcrumb_items() {
        let context = page_view_context("Hardware/Video/Amd", "Schede video AMD", "", "");

        assert_eq!(
            context.get("breadcrumb"),
            Some(&serde_json::json!([
                {"label": "Hardware", "href": "/Hardware"},
                {"label": "Video", "href": "/Hardware/Video"},
                {"label": "Amd", "href": "/Hardware/Video/Amd"}
            ]))
        );
    }
}

/// Adds session-dependent navigation data to a Tera context.
pub fn insert_navigation_context(context: &mut Context, user: Option<&crate::routes::auth::CurrentUser>) {
    context.insert("authenticated", &user.is_some());
    context.insert("can_contribute", &user.is_some_and(|u| u.can_contribute));
    context.insert("can_manage_users", &user.is_some_and(|u| u.role == UserRole::Admin));
    context.insert("can_manage_redirects", &user.is_some_and(|u| u.can_contribute && can_edit_protected(u.role)));
    context.insert("can_manage_archive", &user.is_some_and(|u| can_edit_protected(u.role)));
    context.insert("can_manage_categories", &user.is_some_and(|u| u.can_contribute && can_edit_protected(u.role)));
    if let Some(user) = user {
        context.insert("current_nickname", &user.nickname);
        context.insert("personal_page_url", &format!("/{}", user.nickname));
    }
}
