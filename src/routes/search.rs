//! Public search over current, non-trashed pages and editorial metadata.
use std::sync::Arc;

use axum::{extract::{Query, State}, http::HeaderMap};
use serde::{Deserialize, Serialize};
use tera::Context;

use crate::{
    app_state::AppState,
    error::AppError,
    page_categories, page_metadata,
    page_path::{encoded_page_url, normalize_page_path, page_title_from_path},
};
use super::{
    auth::current_user_on,
    pages::{can_read_hidden, insert_navigation_context, render_template, AppResult},
};

const SEARCH_PATH: &str = "/~ricerca";
const PAGE_SIZE: i64 = 50;

// Parameters are bound, never interpolated. The path separator is literal:
// a descendant of Hardware/Video is not Hardware/VideoCard or the parent itself.
// instr() also treats percent signs and underscores as literal characters.
const SEARCH_SQL: &str = "
    SELECT p.path, p.title FROM pages p
    WHERE p.trashed_at IS NULL
      AND ((?2 = '' AND ?1 <> 'subpages') OR CASE ?1
          WHEN 'subpages' THEN instr(p.path, ?2 || '/') = 1
          WHEN 'text' THEN CASE WHEN p.is_hidden=0 OR ?7
                               THEN instr(lower(p.markdown), lower(?2)) > 0 ELSE 0 END
          ELSE (instr(lower(p.title), lower(?2)) > 0
                OR instr(lower(p.path), lower(?2)) > 0)
          END)
      AND (?3 = '' OR EXISTS (
          SELECT 1 FROM page_ubuntu_releases r
          WHERE r.page_id = p.id AND r.version = ?3))
      AND (?4 IS NULL OR EXISTS (
          SELECT 1 FROM page_categories c
          WHERE c.page_id = p.id AND c.category_id = ?4))
    ORDER BY p.path COLLATE NOCASE, p.path
    LIMIT ?5 OFFSET ?6";

#[derive(Deserialize)]
#[serde(default)]
pub struct SearchForm {
    q: String,
    mode: String,
    version: String,
    category: String,
    page: u32,
}

impl Default for SearchForm {
    fn default() -> Self {
        Self {
            q: String::new(), mode: "title".into(),
            version: String::new(), category: String::new(), page: 1,
        }
    }
}

impl SearchForm {
    fn validate(&mut self) -> Result<Option<i64>, AppError> {
        self.q = self.q.trim().to_owned();
        if self.q.encode_utf16().count() > 255 || self.q.chars().any(char::is_control) {
            return Err(AppError::BadRequest("Inserisci un testo di massimo 255 caratteri su una sola riga.".into()));
        }
        if !matches!(self.mode.as_str(), "title" | "text" | "subpages") || self.page == 0 {
            return Err(AppError::BadRequest("Parametri di ricerca non validi.".into()));
        }
        if self.mode == "subpages" {
            if self.q.is_empty() {
                if !self.version.is_empty() || !self.category.is_empty() {
                    return Err(AppError::BadRequest("Indica il percorso delle sottopagine da cercare.".into()));
                }
            } else {
                self.q = normalize_page_path(&self.q)
                    .map_err(|error| AppError::BadRequest(error.to_string()))?;
            }
        }
        if self.category.is_empty() {
            Ok(None)
        } else {
            self.category.parse::<i64>().ok().filter(|id| *id > 0).map(Some)
                .ok_or_else(|| AppError::BadRequest("Categoria non valida.".into()))
        }
    }

    fn url(&self, page: u32) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("mode", &self.mode)
            .append_pair("q", &self.q)
            .append_pair("version", &self.version)
            .append_pair("category", &self.category);
        if page > 1 {
            query.append_pair("page", &page.to_string());
        }
        format!("{SEARCH_PATH}?{}", query.finish())
    }

    fn has_filters(&self) -> bool {
        !self.q.is_empty() || !self.version.is_empty() || !self.category.is_empty()
    }
}

/// A normal page action opens the same search form with its path and mode set.
pub(super) fn subpages_url(path: &str) -> String {
    SearchForm { q: path.into(), mode: "subpages".into(), ..SearchForm::default() }.url(1)
}

#[derive(Serialize)]
struct PageEntry {
    path: String,
    href: String,
    custom_title: Option<String>,
}

#[derive(Serialize)]
struct ReleaseOption {
    version: String,
    is_lts: bool,
    selected: bool,
}

pub async fn view(
    State(state): State<Arc<AppState>>,
    Query(mut form): Query<SearchForm>,
    headers: HeaderMap,
) -> AppResult {
    let category_id = form.validate()?;
    let mut tx = state.database.begin().await?;
    let user = current_user_on(&mut tx, &headers).await?;

    let catalog = page_metadata::load_catalog(&mut tx).await?;
    if !form.version.is_empty() && !catalog.iter().any(|r| r.version == form.version) {
        return Err(AppError::BadRequest("Versione Ubuntu non presente nel catalogo.".into()));
    }
    let mut supported = Vec::new();
    let mut previous = Vec::new();
    for release in catalog.into_iter().rev() {
        let option = ReleaseOption {
            selected: release.version == form.version,
            version: release.version,
            is_lts: release.is_lts,
        };
        if release.standard_supported {
            supported.push(option);
        } else {
            previous.push(option);
        }
    }

    let selected = if let Some(id) = category_id {
        let catalog = page_categories::load_catalog(&mut tx).await?;
        vec![catalog.into_iter().find(|c| c.id == id)
            .ok_or_else(|| AppError::BadRequest("Categoria non presente nel catalogo.".into()))?]
    } else {
        Vec::new()
    };
    let groups = page_categories::editor_groups(&mut tx, &selected).await?;

    let has_filters = form.has_filters();
    let offset = i64::from(form.page - 1) * PAGE_SIZE;
    let mut rows = if has_filters {
        sqlx::query_as::<_, (String, String)>(SEARCH_SQL)
            .bind(&form.mode)
            .bind(&form.q)
            .bind(&form.version)
            .bind(category_id)
            .bind(PAGE_SIZE + 1)
            .bind(offset)
            .bind(can_read_hidden(user.as_ref()))
            .fetch_all(&mut *tx).await?
    } else {
        Vec::new()
    };
    tx.commit().await?;

    let next = rows.len() > PAGE_SIZE as usize;
    rows.truncate(PAGE_SIZE as usize);
    let pages: Vec<_> = rows.into_iter().map(|(path, title)| PageEntry {
        href: encoded_page_url(&path),
        custom_title: (title != page_title_from_path(&path)).then_some(title),
        path,
    }).collect();

    let mut context = Context::new();
    insert_navigation_context(&mut context, user.as_ref());
    context.insert("show_search", &true);
    context.insert("q", &form.q);
    context.insert("search_mode", &form.mode);
    context.insert("supported", &supported);
    context.insert("previous", &previous);
    context.insert("category_groups", &groups);
    context.insert("has_filters", &has_filters);
    context.insert("has_more", &next);
    context.insert("pages", &pages);
    context.insert("first_result", &(offset + 1));
    context.insert("last_result", &(offset + pages.len() as i64));
    if has_filters && form.page > 1 {
        context.insert("previous_url", &form.url(form.page - 1));
    }
    if next && let Some(page) = form.page.checked_add(1) {
        context.insert("next_url", &form.url(page));
    }
    render_template(&state, "search.html", context).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subpages_action_encodes_query() {
        let url = subpages_url("Hardware/Unità");
        assert!(url.starts_with("/~ricerca?mode=subpages&q=Hardware%2FUnit%C3%A0"));
    }

    #[test]
    fn validation_normalizes_only_subpage_paths() {
        let mut form = SearchForm { q: " /Hardware//Video/ ".into(), mode: "subpages".into(), ..SearchForm::default() };
        assert_eq!(form.validate().unwrap(), None);
        assert_eq!(form.q, "Hardware/Video");
        form.q = "Hardware/../Video".into();
        assert!(form.validate().is_err());
        let mut form = SearchForm { q: "  video_100%  ".into(), ..SearchForm::default() };
        assert_eq!(form.validate().unwrap(), None);
        assert_eq!(form.q, "video_100%");
        form.category = "0".into();
        assert!(form.validate().is_err());
    }
}
