//! Editorial metadata and the Ubuntu series catalog.
//! Editorial values are independent of the current support policy.

use serde::{Deserialize, Serialize};
use sqlx::{Sqlite, SqliteConnection, Transaction};
use crate::{error::AppError, page_categories::{self, Category, EditorCategoryGroup}};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct UbuntuRelease {
    pub version: String,
    pub is_lts: bool,
    pub standard_supported: bool,
    pub pro_supported: bool,
}

/// Includes old releases, but never unpublished ones. Support is derived at read time.
pub async fn load_catalog(
    connection: &mut SqliteConnection,
) -> Result<Vec<UbuntuRelease>, sqlx::Error> {
    load_catalog_on(connection, None).await
}

/// An explicit date makes tests independent of the machine clock.
/// None uses SQLite's UTC current date.
async fn load_catalog_on(
    connection: &mut SqliteConnection,
    as_of: Option<&str>,
) -> Result<Vec<UbuntuRelease>, sqlx::Error> {
    sqlx::query_as::<_, UbuntuRelease>(
        "WITH clock AS (SELECT COALESCE(?, CURRENT_DATE) AS today)
         SELECT version, is_lts,
                (clock.today < standard_support_ends_on) AS standard_supported,
                (clock.today >= standard_support_ends_on AND
                 COALESCE(clock.today < pro_support_ends_on, 0)) AS pro_supported
         FROM ubuntu_releases CROSS JOIN clock
         WHERE released_on <= clock.today
         ORDER BY released_on",
    )
    .bind(as_of)
    .fetch_all(connection)
    .await
}

/// Only editorial values: derived support information is never part of a snapshot.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PageMetadata {
    // A sorted set represented as a vector for convenient rendering and comparison.
    versions: Vec<String>,
    forum_topic_id: Option<i64>,
    categories: Vec<Category>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MetadataError {
    UnknownVersion(String),
    InvalidForumUrl,
}

/// Derived presentation status; never persisted in a revision.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideSupport {
    Unspecified,
    Standard,
    Pro,
    Obsolete,
}

/// Filtered public presentation, not the stored editorial selections.
#[derive(Debug, Serialize)]
pub struct GuidePresentation {
    pub support: GuideSupport,
    pub versions: Vec<String>,
}

impl PageMetadata {
    /// Validate against the catalog. Old releases are valid; unknown ones are not.
    pub fn from_input(
        versions: &[String],
        forum_url: &str,
        catalog: &[UbuntuRelease],
    ) -> Result<Self, MetadataError> {
        for version in versions {
            if !catalog.iter().any(|release| &release.version == version) {
                return Err(MetadataError::UnknownVersion(version.clone()));
            }
        }

        Ok(Self::from_stored(versions.to_vec(), parse_forum_topic(forum_url)?))
    }

    // Database constraints ensure valid identifiers; use the same ordering as input.
    fn from_stored(mut versions: Vec<String>, forum_topic_id: Option<i64>) -> Self {
        // Length then lexical order is chronological (9.10 before 10.04).
        versions.sort_unstable_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        versions.dedup();
        Self { versions, forum_topic_id, categories: Vec::new() }
    }

    pub fn view(&self) -> MetadataView<'_> {
        MetadataView { versions: self.versions(), forum_url: self.forum_url() }
    }

    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    pub fn versions(&self) -> &[String] {
        &self.versions
    }

    pub fn forum_topic_id(&self) -> Option<i64> {
        self.forum_topic_id
    }

    pub fn forum_url(&self) -> Option<String> {
        self.forum_topic_id.map(|id| format!("https://forum.ubuntu-it.org/viewtopic.php?t={id}"))
    }

    /// Prefer standard support, then ordinary Pro/ESM, then an obsolete
    /// warning. Never alter the saved selections, even when dates change.
    pub fn guide_presentation(&self, catalog: &[UbuntuRelease]) -> GuidePresentation {
        let mut standard = Vec::new();
        let mut pro = Vec::new();
        // The stored order is chronological, including older single-digit years.
        for version in &self.versions {
            if let Some(release) = catalog.iter().find(|r| &r.version == version) {
                if release.standard_supported {
                    standard.push(version.clone());
                } else if release.pro_supported {
                    pro.push(version.clone());
                }
            }
        }

        let (support, versions) = if self.versions.is_empty() {
            (GuideSupport::Unspecified, Vec::new())
        } else if !standard.is_empty() {
            (GuideSupport::Standard, standard)
        } else if !pro.is_empty() {
            (GuideSupport::Pro, pro)
        } else {
            (GuideSupport::Obsolete, Vec::new())
        };
        GuidePresentation { support, versions }
    }
}

/// Renderable options, grouped by the server's current support policy.
#[derive(Serialize)]
pub struct EditorRelease {
    version: String,
    is_lts: bool,
    checked: bool,
}

#[derive(Serialize)]
pub struct EditorMetadata {
    supported: Vec<EditorRelease>,
    previous: Vec<EditorRelease>,
    previous_selected: usize,
    forum_url: String,
    category_groups: Vec<EditorCategoryGroup>,
}

impl EditorMetadata {
    pub async fn load(
        connection: &mut SqliteConnection,
        metadata: &PageMetadata,
    ) -> Result<Self, AppError> {
        let catalog = load_catalog(connection).await?;
        let mut editor = Self::from_catalog(catalog, metadata)?;
        editor.category_groups = page_categories::editor_groups(connection, metadata.categories()).await?;
        Ok(editor)
    }

    fn from_catalog(catalog: Vec<UbuntuRelease>, metadata: &PageMetadata) -> Result<Self, AppError> {
        // Never silently drop an already selected version if the catalog is
        // unexpectedly incomplete (for example because the clock went back).
        if metadata.versions().iter().any(|version| !catalog.iter().any(|r| &r.version == version)) {
            return Err(AppError::Internal("Il catalogo Ubuntu non contiene tutte le versioni selezionate.".into()));
        }
        let mut supported = Vec::new();
        let mut previous = Vec::new();
        let mut previous_selected = 0;
        for release in catalog.into_iter().rev() {
            let checked = metadata.versions().contains(&release.version);
            let option = EditorRelease { version: release.version, is_lts: release.is_lts, checked };
            if release.standard_supported {
                supported.push(option);
            } else {
                if checked { previous_selected += 1; }
                previous.push(option);
            }
        }
        Ok(Self {
            supported, previous, previous_selected,
            forum_url: metadata.forum_url().unwrap_or_default(),
            category_groups: Vec::new(),
        })
    }
}

/// A supplied object replaces releases and forum; category_ids is optional for legacy clients.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataInput {
    versions: Vec<String>,
    forum_url: String,
    // Legacy clients omit this field and must not clear existing memberships.
    #[serde(default)]
    category_ids: Option<Vec<i64>>,
}

impl MetadataInput {
    pub async fn validate(&self, connection: &mut SqliteConnection, page_id: Option<i64>) -> Result<PageMetadata, AppError> {
        let catalog = load_catalog(connection).await?;
        let mut metadata = PageMetadata::from_input(&self.versions, &self.forum_url, &catalog)
            .map_err(|error| match error {
                MetadataError::UnknownVersion(_) => AppError::InvalidMetadata(
                    "Una delle versioni Ubuntu selezionate non è presente nel catalogo.".into(),
                ),
                MetadataError::InvalidForumUrl => AppError::InvalidMetadata(
                    "Inserisci un indirizzo HTTPS valido di una discussione del forum ubuntu-it.".into(),
                ),
            })?;
        metadata.categories = match (self.category_ids.as_deref(), page_id) {
            (Some(ids), _) => page_categories::validate(connection, ids).await?,
            (None, Some(id)) => page_categories::load_current(connection, id).await?,
            (None, None) => Vec::new(),
        };
        Ok(metadata)
    }
}

/// Safe values for Tera. The URL is reconstructed from the numeric topic ID.
#[derive(Serialize)]
pub struct MetadataView<'a> {
    versions: &'a [String],
    forum_url: Option<String>,
}

/// Read the current editorial metadata within the caller’s database snapshot.
pub async fn load_current(
    connection: &mut SqliteConnection,
    page_id: i64,
) -> Result<PageMetadata, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Option<i64>, Option<String>)>(
        "SELECT p.forum_topic_id, v.version FROM pages p
         LEFT JOIN page_ubuntu_releases v ON v.page_id = p.id
         WHERE p.id = ?",
    )
    .bind(page_id)
    .fetch_all(&mut *connection)
    .await?;
    let mut metadata = metadata_from_rows(rows)?;
    metadata.categories = page_categories::load_current(connection, page_id).await?;
    Ok(metadata)
}

/// Read the independent snapshot using the revision's global ID.
pub async fn load_revision(
    connection: &mut SqliteConnection,
    revision_id: i64,
) -> Result<PageMetadata, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Option<i64>, Option<String>)>(
        "SELECT r.forum_topic_id, v.version FROM page_revisions r
         LEFT JOIN page_revision_ubuntu_releases v ON v.revision_id = r.id
         WHERE r.id = ?",
    )
    .bind(revision_id)
    .fetch_all(&mut *connection)
    .await?;
    let mut metadata = metadata_from_rows(rows)?;
    metadata.categories = page_categories::load_revision(connection, revision_id).await?;
    Ok(metadata)
}

fn metadata_from_rows(rows: Vec<(Option<i64>, Option<String>)>) -> Result<PageMetadata, sqlx::Error> {
    let topic = rows.first().ok_or(sqlx::Error::RowNotFound)?.0;
    let versions = rows.into_iter().filter_map(|(_, version)| version).collect();
    Ok(PageMetadata::from_stored(versions, topic))
}

/// Only call from an authorized write transaction, before appending the revision.
pub(crate) async fn replace_current(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    metadata: &PageMetadata,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE pages SET forum_topic_id = ? WHERE id = ?")
        .bind(metadata.forum_topic_id())
        .bind(page_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM page_ubuntu_releases WHERE page_id = ?")
        .bind(page_id)
        .execute(&mut **tx)
        .await?;
    for version in metadata.versions() {
        sqlx::query("INSERT INTO page_ubuntu_releases (page_id, version) VALUES (?, ?)")
            .bind(page_id)
            .bind(version)
            .execute(&mut **tx)
            .await?;
    }
    page_categories::replace_current(tx, page_id, metadata.categories()).await
}

/// Copy the current release associations into a newly inserted revision.
pub(crate) async fn snapshot_releases(
    tx: &mut Transaction<'_, Sqlite>,
    page_id: i64,
    revision_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO page_revision_ubuntu_releases (revision_id, version)
         SELECT ?, version FROM page_ubuntu_releases WHERE page_id = ?",
    )
    .bind(revision_id)
    .bind(page_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Store a positive SQLite integer, never user-supplied URL text.
/// Accept only direct HTTPS topic links with one t and optionally one f.
/// No network request: this does not establish that the topic exists.
fn parse_forum_topic(input: &str) -> Result<Option<i64>, MetadataError> {
    let input = input.trim_matches(' ');
    if input.is_empty() {
        return Ok(None);
    }
    let invalid = MetadataError::InvalidForumUrl;
    // Reject characters that URL parsers may silently normalize or decode.
    if !input.is_ascii()
        || input.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        || input.contains(['\\', '%', '+'])
    {
        return Err(invalid);
    }

    let url = Url::parse(input).map_err(|_| MetadataError::InvalidForumUrl)?;
    if url.scheme() != "https"
        || url.host_str() != Some("forum.ubuntu-it.org")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.path() != "/viewtopic.php"
        || url.fragment().is_some()
    {
        return Err(invalid);
    }

    // Check the original structure too: Url may normalize empty credentials,
    // default ports, missing slashes or path dot segments.
    let Some((base, query)) = input.split_once('?') else {
        return Err(invalid);
    };
    let Some(authority) = base.strip_suffix("/viewtopic.php") else {
        return Err(invalid);
    };
    if !authority.eq_ignore_ascii_case("https://forum.ubuntu-it.org") {
        return Err(invalid);
    }

    let mut topic = None;
    let mut forum = None;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(invalid);
        };
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid);
        }
        let id = value.parse::<i64>().map_err(|_| MetadataError::InvalidForumUrl)?;
        if id <= 0 {
            return Err(invalid);
        }
        match key {
            "t" if topic.is_none() => topic = Some(id),
            "f" if forum.is_none() => forum = Some(id),
            _ => return Err(invalid),
        }
    }

    topic.map(Some).ok_or(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};

    async fn database() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        pool
    }

    fn versions(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[tokio::test]
    async fn editor_groups_preserve_selected_versions_when_support_ends() {
        let pool = database().await;
        let mut connection = pool.acquire().await.unwrap();
        let before = load_catalog_on(&mut connection, Some("2026-07-08")).await.unwrap();
        let draft = PageMetadata::from_input(
            &versions(&["25.10", "4.10"]),
            "https://forum.ubuntu-it.org/viewtopic.php?f=46&t=620826",
            &before,
        ).unwrap();
        let options = EditorMetadata::from_catalog(before, &draft).unwrap();
        assert!(options.supported.iter().any(|r| r.version == "25.10" && r.checked));
        assert_eq!(options.previous_selected, 1);
        assert_eq!(options.forum_url, "https://forum.ubuntu-it.org/viewtopic.php?t=620826");

        let after = load_catalog_on(&mut connection, Some("2026-07-09")).await.unwrap();
        let options = EditorMetadata::from_catalog(after.clone(), &draft).unwrap();
        assert!(!options.supported.iter().any(|r| r.version == "25.10"));
        assert!(options.previous.iter().any(|r| r.version == "25.10" && r.checked));
        assert_eq!(options.previous_selected, 2);
        let empty = EditorMetadata::from_catalog(after, &PageMetadata::default()).unwrap();
        assert_eq!(empty.previous_selected, 0);
        assert!(empty.supported.iter().chain(&empty.previous).all(|r| !r.checked));
        assert!(empty.forum_url.is_empty());
        assert!(EditorMetadata::from_catalog(vec![], &draft).is_err());
    }

    #[test]
    fn accepts_optional_and_canonical_forum_links() {
        assert_eq!(parse_forum_topic("").unwrap(), None);
        assert_eq!(parse_forum_topic("   ").unwrap(), None);
        assert_eq!(
            parse_forum_topic("https://forum.ubuntu-it.org/viewtopic.php?f=46&t=620826").unwrap(),
            Some(620826)
        );
        assert_eq!(
            parse_forum_topic(" https://forum.ubuntu-it.org/viewtopic.php?t=000641900 ").unwrap(),
            Some(641900)
        );
        assert_eq!(
            parse_forum_topic("https://forum.ubuntu-it.org/viewtopic.php?t=641900&f=46").unwrap(),
            Some(641900)
        );
    }

    #[test]
    fn rejects_invalid_or_ambiguous_forum_links() {
        for input in [
            "http://forum.ubuntu-it.org/viewtopic.php?t=1",
            "https://forum.ubuntu-it.org.evil.test/viewtopic.php?t=1",
            "https://forum.ubuntu-it.org@evil.test/viewtopic.php?t=1",
            "https://user@forum.ubuntu-it.org/viewtopic.php?t=1",
            "https://@forum.ubuntu-it.org/viewtopic.php?t=1",
            "https://forum.ubuntu-it.org:443/viewtopic.php?t=1",
            "https:///forum.ubuntu-it.org/viewtopic.php?t=1",
            "https://forum.ubuntu-it.org/a/../viewtopic.php?t=1",
            "https://forum.ubuntu-it.org/viewforum.php?t=1",
            "https://forum.ubuntu-it.org/viewtopic.php?f=46",
            "https://forum.ubuntu-it.org/viewtopic.php?t=1&t=1",
            "https://forum.ubuntu-it.org/viewtopic.php?t=1&f=46&f=47",
            "https://forum.ubuntu-it.org/viewtopic.php?t=0",
            "https://forum.ubuntu-it.org/viewtopic.php?t=-1",
            "https://forum.ubuntu-it.org/viewtopic.php?t=1.5",
            "https://forum.ubuntu-it.org/viewtopic.php?t=9223372036854775808",
            "https://forum.ubuntu-it.org/viewtopic.php?t=%31",
            "https://forum.ubuntu-it.org/viewtopic.php?t=1#p1",
            "https://forum.ubuntu-it.org/viewtopic.php?t=1&sid=123",
            "https://forum.ubuntu-it.org/viewtopic.php?t=1&",
            "https://forum.ubuntu-it.org/viewtopic.php?t=1\n",
            "https://forum.ubuntu-it.org\\viewtopic.php?t=1",
        ] {
            assert_eq!(parse_forum_topic(input), Err(MetadataError::InvalidForumUrl), "{input}");
        }
    }

    #[tokio::test]
    async fn catalog_support_and_normalization() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();
        let catalog = load_catalog_on(&mut conn, Some("2026-12-06")).await.unwrap();

        assert_eq!(catalog.len(), 45);
        assert_eq!(catalog.first().unwrap().version, "4.10");
        assert_eq!(catalog.last().unwrap().version, "26.10");
        assert_eq!(
            catalog.iter().filter(|r| r.standard_supported)
                .map(|r| r.version.as_str()).collect::<Vec<_>>(),
            vec!["22.04", "24.04", "26.04", "26.10"]
        );

        let first = PageMetadata::from_input(
            &versions(&["26.04", "9.10", "10.04", "26.04", "24.04"]),
            "https://forum.ubuntu-it.org/viewtopic.php?f=46&t=1",
            &catalog,
        ).unwrap();
        let same = PageMetadata::from_input(
            &versions(&["24.04", "10.04", "26.04", "9.10"]),
            "https://forum.ubuntu-it.org/viewtopic.php?t=1",
            &catalog,
        ).unwrap();
        assert_eq!(first, same);
        assert_eq!(first.versions(), versions(&["9.10", "10.04", "24.04", "26.04"]).as_slice());
        assert_eq!(first.forum_topic_id(), Some(1));
        assert_eq!(first.forum_url().as_deref(), Some("https://forum.ubuntu-it.org/viewtopic.php?t=1"));
        let presentation = first.guide_presentation(&catalog);
        assert_eq!(presentation.support, GuideSupport::Standard);
        assert_eq!(presentation.versions, versions(&["24.04", "26.04"]));
        let pro_only = PageMetadata::from_input(&versions(&["4.10", "20.04", "18.04"]), "", &catalog).unwrap();
        let presentation = pro_only.guide_presentation(&catalog);
        assert_eq!(presentation.support, GuideSupport::Pro);
        assert_eq!(presentation.versions, versions(&["18.04", "20.04"]));
        let obsolete = PageMetadata::from_input(&versions(&["4.10", "16.04"]), "", &catalog).unwrap();
        let presentation = obsolete.guide_presentation(&catalog);
        assert_eq!(presentation.support, GuideSupport::Obsolete);
        assert!(presentation.versions.is_empty());
        assert_eq!(PageMetadata::default().guide_presentation(&catalog).support, GuideSupport::Unspecified);
        assert_eq!(
            PageMetadata::from_input(&versions(&["20.04"]), "", &catalog).unwrap().guide_presentation(&catalog).support,
            GuideSupport::Pro
        );
        assert_eq!(
            PageMetadata::from_input(&versions(&["24.04"]), "", &catalog).unwrap().guide_presentation(&catalog).support,
            GuideSupport::Standard
        );
        for bad in ["99.99", "24.04.1", "04.10", "27.04"] {
            assert_eq!(
                PageMetadata::from_input(&versions(&[bad]), "", &catalog),
                Err(MetadataError::UnknownVersion(bad.into()))
            );
        }
    }

    #[tokio::test]
    async fn support_expires_without_changing_editorial_values() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();
        let before = load_catalog_on(&mut conn, Some("2026-07-08")).await.unwrap();
        let after = load_catalog_on(&mut conn, Some("2026-07-09")).await.unwrap();
        assert!(!before.iter().any(|r| r.version == "26.10"));

        let metadata = PageMetadata::from_input(&versions(&["25.10"]), "", &before).unwrap();
        assert_eq!(metadata.guide_presentation(&before).support, GuideSupport::Standard);
        assert_eq!(metadata.guide_presentation(&after).support, GuideSupport::Obsolete);
        assert_eq!(metadata, PageMetadata::from_input(&versions(&["25.10"]), "", &after).unwrap());

        let before = load_catalog_on(&mut conn, Some("2027-05-31")).await.unwrap();
        let after = load_catalog_on(&mut conn, Some("2027-06-01")).await.unwrap();
        let metadata = PageMetadata::from_input(&versions(&["22.04"]), "", &before).unwrap();
        assert_eq!(metadata.guide_presentation(&before).support, GuideSupport::Standard);
        assert_eq!(metadata.guide_presentation(&after).support, GuideSupport::Pro);
        let before = load_catalog_on(&mut conn, Some("2032-05-31")).await.unwrap();
        let after = load_catalog_on(&mut conn, Some("2032-06-01")).await.unwrap();
        assert_eq!(metadata.guide_presentation(&before).support, GuideSupport::Pro);
        assert_eq!(metadata.guide_presentation(&after).support, GuideSupport::Obsolete);
        assert_eq!(metadata, PageMetadata::from_input(&versions(&["22.04"]), "", &after).unwrap());
    }

    #[tokio::test]
    async fn database_constraints_and_independent_snapshots() {
        let pool = database().await;
        let mut conn = pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO pages (id, path, title, markdown) VALUES (1, 'Prova', 'Prova', 'A')")
            .execute(&mut *conn).await.unwrap();
        sqlx::query("INSERT INTO page_revisions (id, page_id, revision_number, title, markdown)
                     VALUES (1, 1, 1, 'Prova', 'A')")
            .execute(&mut *conn).await.unwrap();

        let topic: Option<i64> = sqlx::query_scalar("SELECT forum_topic_id FROM pages WHERE id = 1")
            .fetch_one(&mut *conn).await.unwrap();
        assert_eq!(topic, None);
        let topic: Option<i64> = sqlx::query_scalar("SELECT forum_topic_id FROM page_revisions WHERE id = 1")
            .fetch_one(&mut *conn).await.unwrap();
        assert_eq!(topic, None);

        for invalid in [
            "UPDATE pages SET forum_topic_id = 0 WHERE id = 1",
            "UPDATE page_revisions SET forum_topic_id = -1 WHERE id = 1",
            "UPDATE ubuntu_releases SET pro_support_ends_on = '2099-01-01' WHERE version = '26.10'",
            "UPDATE ubuntu_releases SET pro_support_ends_on = '2020-01-01' WHERE version = '24.04'",
            "UPDATE pages SET forum_topic_id = 1.5 WHERE id = 1",
            "INSERT INTO page_ubuntu_releases VALUES (1, '99.99')",
            "INSERT INTO page_revision_ubuntu_releases VALUES (1, '99.99')",
            "INSERT INTO page_ubuntu_releases VALUES (999, '24.04')",
            "INSERT INTO page_revision_ubuntu_releases VALUES (999, '24.04')",
        ] {
            assert!(sqlx::query(invalid).execute(&mut *conn).await.is_err(), "{invalid}");
        }

        // Synthetic fixture: the actual write workflow belongs to Step 2.
        for statement in [
            "UPDATE pages SET forum_topic_id = 123 WHERE id = 1",
            "UPDATE page_revisions SET forum_topic_id = 123 WHERE id = 1",
            "INSERT INTO page_ubuntu_releases VALUES (1, '24.04')",
            "INSERT INTO page_revision_ubuntu_releases VALUES (1, '24.04')",
            "DELETE FROM page_ubuntu_releases WHERE page_id = 1",
            "INSERT INTO page_ubuntu_releases VALUES (1, '26.04')",
            "UPDATE pages SET forum_topic_id = NULL WHERE id = 1",
        ] {
            sqlx::query(statement).execute(&mut *conn).await.unwrap();
        }
        assert!(sqlx::query("INSERT INTO page_ubuntu_releases VALUES (1, '26.04')")
            .execute(&mut *conn).await.is_err());
        assert!(sqlx::query("INSERT INTO page_revision_ubuntu_releases VALUES (1, '24.04')")
            .execute(&mut *conn).await.is_err());
        assert!(sqlx::query("DELETE FROM ubuntu_releases WHERE version = '24.04'")
            .execute(&mut *conn).await.is_err());

        let historical: String = sqlx::query_scalar("SELECT version FROM page_revision_ubuntu_releases WHERE revision_id = 1")
            .fetch_one(&mut *conn).await.unwrap();
        assert_eq!(historical, "24.04");
        let topic: Option<i64> = sqlx::query_scalar("SELECT forum_topic_id FROM page_revisions WHERE id = 1")
            .fetch_one(&mut *conn).await.unwrap();
        assert_eq!(topic, Some(123));

        sqlx::query("DELETE FROM pages WHERE id = 1").execute(&mut *conn).await.unwrap();
        let current_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_ubuntu_releases")
            .fetch_one(&mut *conn).await.unwrap();
        let historical_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_revision_ubuntu_releases")
            .fetch_one(&mut *conn).await.unwrap();
        assert_eq!((current_count, historical_count), (0, 0));
    }
}
