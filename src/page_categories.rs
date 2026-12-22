//! Editorial category catalog and independent current/revision memberships.

use crate::{error::AppError, page_path::encoded_page_url};
use serde::Serialize;
use sqlx::{Sqlite, SqliteConnection, Transaction};

pub const CATEGORY_GROUPS: [(&str, &str); 3] =
    [("guide", "Guide"), ("servizio", "Servizio"), ("comunita", "Comunità")];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Category {
    pub id: i64,
    pub name: String,
    pub category_group: String,
}

pub async fn load_catalog(connection: &mut SqliteConnection) -> Result<Vec<Category>, sqlx::Error> {
    sqlx::query_as::<_, Category>(
        "SELECT id, name, category_group FROM categories ORDER BY id",
    ).fetch_all(connection).await
}

pub async fn load_current(connection: &mut SqliteConnection, page_id: i64) -> Result<Vec<Category>, sqlx::Error> {
    sqlx::query_as::<_, Category>(
        "SELECT c.id, c.name, c.category_group FROM page_categories pc
         JOIN categories c ON c.id = pc.category_id WHERE pc.page_id = ? ORDER BY c.id",
    ).bind(page_id).fetch_all(connection).await
}

pub async fn load_revision(connection: &mut SqliteConnection, revision_id: i64) -> Result<Vec<Category>, sqlx::Error> {
    sqlx::query_as::<_, Category>(
        "SELECT c.id, c.name, c.category_group FROM page_revision_categories pc
         JOIN categories c ON c.id = pc.category_id WHERE pc.revision_id = ? ORDER BY c.id",
    ).bind(revision_id).fetch_all(connection).await
}

/// Validate every supplied ID under the write guard. Sort/deduplicate so
/// repeated or reordered selections cannot create spurious revisions.
pub async fn validate(connection: &mut SqliteConnection, ids: &[i64]) -> Result<Vec<Category>, AppError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let catalog = load_catalog(connection).await?;
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().map(|id| {
        catalog.binary_search_by_key(&id, |c| c.id).ok().map(|i| catalog[i].clone())
            .ok_or_else(|| AppError::InvalidMetadata(
                "Una delle categorie selezionate non è più disponibile. Verifica le categorie della pagina.".into()
            ))
    }).collect()
}

#[derive(Serialize)]
pub struct EditorCategory {
    id: i64,
    name: String,
    checked: bool,
}

#[derive(Serialize)]
pub struct EditorCategoryGroup {
    label: &'static str,
    options: Vec<EditorCategory>,
}

/// Grouping is presentation only, not a hierarchy or an extra association.
pub async fn editor_groups(
    connection: &mut SqliteConnection,
    selected: &[Category],
) -> Result<Vec<EditorCategoryGroup>, sqlx::Error> {
    let catalog = load_catalog(connection).await?;
    let mut groups = Vec::new();
    for (key, label) in CATEGORY_GROUPS {
        let mut options: Vec<_> = catalog.iter().filter(|c| c.category_group == key)
            .map(|c| EditorCategory {
                id: c.id,
                name: c.name.clone(),
                checked: selected.iter().any(|s| s.id == c.id),
            }).collect();
        options.sort_by_key(|c| c.name.to_lowercase());
        if !options.is_empty() {
            groups.push(EditorCategoryGroup { label, options });
        }
    }
    Ok(groups)
}

/// Called only in the same authorized transaction as the page revision.
pub(crate) async fn replace_current(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    categories: &[Category],
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM page_categories WHERE page_id = ?")
        .bind(page_id).execute(&mut **tx).await?;
    for category in categories {
        sqlx::query("INSERT INTO page_categories (page_id, category_id) VALUES (?, ?)")
            .bind(page_id).bind(category.id).execute(&mut **tx).await?;
    }
    Ok(())
}

pub(crate) async fn snapshot(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    revision_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO page_revision_categories (revision_id, category_id)
         SELECT ?, category_id FROM page_categories WHERE page_id = ?",
    ).bind(revision_id).bind(page_id).execute(&mut **tx).await?;
    Ok(())
}

/// The catalog name is one path segment, encoded for non-ASCII and spaces.
pub fn category_url(name: &str) -> String {
    encoded_page_url(&format!("~categoria/{name}"))
}

#[derive(Serialize)]
pub struct CategoryLink<'a> {
    name: &'a str,
    href: String,
}

pub fn links(categories: &[Category]) -> Vec<CategoryLink<'_>> {
    categories.iter().map(|category| CategoryLink {
        name: &category.name, href: category_url(&category.name),
    }).collect()
}

/// Only public, non-trashed pages are counted for the public catalog.
/// The management-only counts are skipped on ordinary requests.
#[derive(sqlx::FromRow)]
pub struct CategoryUsage {
    pub id: i64,
    pub name: String,
    pub category_group: String,
    pub active_count: i64,
    pub current_count: i64,
    pub revision_count: i64,
}

pub async fn usage(
    connection: &mut SqliteConnection,
    id: Option<i64>,
    management: bool,
) -> Result<Vec<CategoryUsage>, sqlx::Error> {
    sqlx::query_as::<_, CategoryUsage>(
        "SELECT c.id, c.name, c.category_group,
            (SELECT COUNT(*) FROM page_categories pc JOIN pages p ON p.id=pc.page_id
             WHERE pc.category_id=c.id AND p.trashed_at IS NULL) AS active_count,
            CASE WHEN ? THEN (SELECT COUNT(*) FROM page_categories pc
             WHERE pc.category_id=c.id) ELSE 0 END AS current_count,
            CASE WHEN ? THEN (SELECT COUNT(*) FROM page_revision_categories rc
             WHERE rc.category_id=c.id) ELSE 0 END AS revision_count
         FROM categories c WHERE (? IS NULL OR c.id=?) ORDER BY c.id",
    ).bind(management).bind(management).bind(id).bind(id)
        .fetch_all(connection).await
}

pub async fn find_by_name(
    connection: &mut SqliteConnection,
    name: &str,
) -> Result<Option<Category>, sqlx::Error> {
    // Exact catalog spelling wins, with a Unicode lowercase fallback.
    // The catalog is deliberately small; SQLite NOCASE alone is ASCII-only.
    let catalog = load_catalog(connection).await?;
    if let Some(category) = catalog.iter().find(|c| c.name == name) {
        return Ok(Some(category.clone()));
    }
    let lower = name.to_lowercase();
    Ok(catalog.into_iter().find(|c| c.name.to_lowercase() == lower))
}

#[derive(sqlx::FromRow)]
pub struct CategoryPage {
    pub path: String,
    pub title: String,
}

pub async fn public_pages(
    connection: &mut SqliteConnection,
    category_id: i64,
) -> Result<Vec<CategoryPage>, sqlx::Error> {
    sqlx::query_as::<_, CategoryPage>(
        "SELECT p.path, p.title FROM page_categories pc
         JOIN pages p ON p.id=pc.page_id
         WHERE pc.category_id=? AND p.trashed_at IS NULL
         ORDER BY p.path COLLATE NOCASE, p.path",
    ).bind(category_id).fetch_all(connection).await
}

/// Validate before catalog writes. Internal spaces and accented letters are
/// allowed; punctuation with special path/URL semantics is not.
pub fn normalize_name(raw: &str) -> Result<String, AppError> {
    let name = raw.trim();
    if raw.chars().any(char::is_control)
        || name.is_empty() || name.encode_utf16().count() > 100
        || !name.chars().any(char::is_alphanumeric)
        || !name.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return Err(AppError::BadRequest(
            "Il nome deve contenere da 1 a 100 caratteri: lettere (anche accentate), numeri, spazi, trattini o underscore.".into()
        ));
    }
    Ok(name.to_owned())
}

pub fn validate_group(group: &str) -> Result<(), AppError> {
    if CATEGORY_GROUPS.iter().any(|(key, _)| *key == group) {
        Ok(())
    } else {
        Err(AppError::BadRequest("Gruppo di categorie non valido.".into()))
    }
}

/// Under the write guard, also check Unicode case variants; the SQLite
/// unique constraint provides a second line of defence for ASCII variants.
pub async fn ensure_unique(
    connection: &mut SqliteConnection,
    name: &str,
    except_id: Option<i64>,
) -> Result<(), AppError> {
    let lower = name.to_lowercase();
    if load_catalog(connection).await?.iter().any(|c| Some(c.id) != except_id && c.name.to_lowercase() == lower) {
        return Err(AppError::Conflict("Esiste già una categoria con questo nome.".into()));
    }
    Ok(())
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn catalog_names_and_urls() {
        assert_eq!(normalize_name("  Unità video  ").unwrap(), "Unità video");
        assert_eq!(normalize_name("Gruppo_Doc-2").unwrap(), "Gruppo_Doc-2");
        assert_eq!(category_url("Accessibilità"), "/~categoria/Accessibilit%C3%A0");
        assert_eq!(category_url("Unità video"), "/~categoria/Unit%C3%A0%20video");
        for bad in ["", " ", "-", ".", "..", "a/b", "a\\b", "foo?x", "foo#x", "x%2F", "a\nb", "<tag>"] {
            assert!(normalize_name(bad).is_err(), "{bad}");
        }
        assert!(normalize_name(&"a".repeat(101)).is_err());
        assert!(validate_group("comunita").is_ok());
        assert!(validate_group("community").is_err());
    }
}
