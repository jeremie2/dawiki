//! Editorial category catalog and independent current/revision memberships.

use crate::error::AppError;
use serde::Serialize;
use sqlx::{Sqlite, SqliteConnection, Transaction};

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
    for (key, label) in [("guide", "Guide"), ("servizio", "Servizio"), ("comunita", "Comunità")] {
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
