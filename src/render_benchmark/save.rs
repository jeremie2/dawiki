//! Step 4: measure the transactional cost of saving changed Markdown snapshots.

use super::{SIZES_KIB, percentile, render_markdown, sample_document, sqlite};
use crate::{edit_locks, page_metadata, revision_store};
use sqlx::SqlitePool;
use std::time::{Duration, Instant};

const SAVE_ROUNDS: usize = 3;
const SAVE_SAMPLES: usize = 30;
const WARMUP_SAVES: usize = 10;
const AUTHOR: i64 = 1;

#[derive(Clone, Copy)]
enum Mode {
    Dynamic,
    Pregenerated,
}

struct Sample {
    total: Duration,
    generation: Duration,
    transaction: Duration,
}

// Same synthetic author and current/historical editorial data in both DBs.
async fn setup(pool: &SqlitePool) {
    sqlx::query("INSERT INTO users (id, nickname, email, role)
                 VALUES (1, 'benchmark', 'benchmark@example.invalid', 'user')")
        .execute(pool).await.unwrap();
    sqlx::query("UPDATE pages SET forum_topic_id = 12345")
        .execute(pool).await.unwrap();
    sqlx::query("UPDATE page_revisions SET forum_topic_id = 12345")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO page_ubuntu_releases (page_id, version)
                 SELECT id, '24.04' FROM pages")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO page_revision_ubuntu_releases (revision_id, version)
                 SELECT id, '24.04' FROM page_revisions")
        .execute(pool).await.unwrap();
}

fn edited_text(base: &str, revision: i64) -> String {
    format!("{base}\nAggiornamento di prova {revision:06}.\n")
}

async fn save_once(pool: &SqlitePool, mode: Mode, path: &str, base: &str) -> Sample {
    // All preparation here models a real editor with an acquired lease.
    // These operations are identical in both modes and outside the timer.
    let mut connection = pool.acquire().await.unwrap();
    let (page_id, revision): (i64, i64) = sqlx::query_as(
        "SELECT id, (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = pages.id)
         FROM pages WHERE path = ?"
    ).bind(path).fetch_one(&mut *connection).await.unwrap();
    let metadata = page_metadata::load_current(&mut *connection, page_id).await.unwrap();
    let lease = edit_locks::acquire(&mut connection, page_id, AUTHOR, revision)
        .await.unwrap().expect("Cannot acquire benchmark lease");
    drop(connection);
    let markdown = edited_text(base, revision + 1);

    // Proposed design: render outside the write transaction, then atomically
    // persist the new snapshot and its derived HTML/TOC after checking the lease.
    let start = Instant::now();
    let (rendered, generation) = match mode {
        Mode::Dynamic => (None, Duration::ZERO),
        Mode::Pregenerated => {
            let generation_start = Instant::now();
            let rendered = render_markdown(&markdown).unwrap();
            (Some(rendered), generation_start.elapsed())
        }
    };
    let transaction_start = Instant::now();
    let mut tx = pool.begin().await.unwrap();
    let consumed = edit_locks::consume_for_save(
        &mut tx, page_id, AUTHOR, &lease.token, revision, path,
    ).await.unwrap();
    assert_eq!(consumed, Some(page_id));

    let changed = revision_store::update_snapshot(
        &mut tx, page_id, None, &markdown, Some(&metadata), AUTHOR, Some("Benchmark"),
    ).await.unwrap();
    assert!(changed, "Every measured save must create a new revision");

    if let Some(rendered) = rendered {
        // Extra UPDATE only in the experimental schema. Same transaction;
        // readers cannot observe a mixed Markdown/HTML revision.
        let result = sqlx::query("UPDATE pages SET html = ?, toc_html = ? WHERE id = ?")
            .bind(rendered.html).bind(rendered.toc_html).bind(page_id)
            .execute(&mut *tx).await.unwrap();
        assert_eq!(result.rows_affected(), 1);
    }
    tx.commit().await.unwrap();

    let transaction = transaction_start.elapsed();
    let total = start.elapsed();
    Sample { total, generation, transaction }
}

async fn round(pool: &SqlitePool, mode: Mode, paths: &[String], base: &str) -> Vec<Sample> {
    for index in 0..WARMUP_SAVES {
        save_once(pool, mode, &paths[index % paths.len()], base).await;
    }
    let mut samples = Vec::with_capacity(SAVE_SAMPLES);
    for index in 0..SAVE_SAMPLES {
        samples.push(save_once(pool, mode, &paths[index % paths.len()], base).await);
    }
    samples
}

fn print_stats(size: usize, bytes: usize, mode: &str, samples: &[Sample]) {
    let mut total: Vec<Duration> = samples.iter().map(|s| s.total).collect();
    let mut generation: Vec<Duration> = samples.iter().map(|s| s.generation).collect();
    let mut transaction: Vec<Duration> = samples.iter().map(|s| s.transaction).collect();
    total.sort_unstable();
    generation.sort_unstable();
    transaction.sort_unstable();
    let mean = total.iter().map(Duration::as_secs_f64).sum::<f64>() * 1e6 / total.len() as f64;
    println!("{size},{bytes},{mode},{},{mean:.3},{:.3},{:.3},{:.3},{:.3},{:.3}",
        total.len(), percentile(&total, 50), percentile(&total, 95), percentile(&total, 99),
        percentile(&generation, 50), percentile(&transaction, 50));
}

async fn verify(dynamic: &SqlitePool, cached: &SqlitePool, paths: &[String], base: &str) {
    let expected_revision = (1 + SAVE_ROUNDS * (SAVE_SAMPLES + WARMUP_SAVES) / paths.len()) as i64;
    for path in paths {
        let d: (i64, String, i64) = sqlx::query_as(
            "SELECT id, markdown, (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = pages.id)
             FROM pages WHERE path = ?"
        ).bind(path).fetch_one(dynamic).await.unwrap();
        let p: (i64, String, i64, String, String) = sqlx::query_as(
            "SELECT id, markdown, (SELECT MAX(revision_number) FROM page_revisions WHERE page_id = pages.id),
                    html, toc_html FROM pages WHERE path = ?"
        ).bind(path).fetch_one(cached).await.unwrap();
        assert_eq!(d.0, p.0);
        assert_eq!(d.2, expected_revision);
        assert_eq!(p.2, expected_revision);
        assert_eq!(d.1, edited_text(base, expected_revision));
        assert_eq!(d.1, p.1);
        let rendered = render_markdown(&p.1).unwrap();
        assert_eq!(rendered.html, p.3, "Stale HTML for {path}");
        assert_eq!(rendered.toc_html, p.4, "Stale TOC for {path}");

        for pool in [dynamic, cached] {
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_revisions WHERE page_id = ?")
                .bind(d.0).fetch_one(pool).await.unwrap();
            assert_eq!(count, expected_revision);
            let latest: (String, Option<i64>) = sqlx::query_as(
                "SELECT markdown, forum_topic_id FROM page_revisions WHERE page_id = ? AND revision_number = ?"
            ).bind(d.0).bind(expected_revision).fetch_one(pool).await.unwrap();
            assert_eq!(latest.0, d.1);
            assert_eq!(latest.1, Some(12345));
            let version: String = sqlx::query_scalar(
                "SELECT v.version FROM page_revision_ubuntu_releases v
                 JOIN page_revisions r ON r.id = v.revision_id
                 WHERE r.page_id = ? AND r.revision_number = ?"
            ).bind(d.0).bind(expected_revision).fetch_one(pool).await.unwrap();
            assert_eq!(version, "24.04");
        }
    }
}

#[tokio::test]
#[ignore = "manual save performance benchmark; run in release mode"]
async fn compare_save() {
    assert!(!cfg!(debug_assertions), "Eseguire con --release");
    assert_eq!(SAVE_SAMPLES % sqlite::PAGES_PER_SIZE, 0);
    assert_eq!(WARMUP_SAVES % sqlite::PAGES_PER_SIZE, 0);

    let lab = sqlite::LabDir::new();
    let dynamic = sqlite::database_with_connections(&lab.0.join("dynamic.db"), 1).await;
    let cached = sqlite::database_with_connections(&lab.0.join("pregenerated.db"), 1).await;
    sqlite::seed(&dynamic, &cached).await;
    setup(&dynamic).await;
    setup(&cached).await;

    let journal: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(&dynamic).await.unwrap();
    let sync: i64 = sqlx::query_scalar("PRAGMA synchronous").fetch_one(&dynamic).await.unwrap();
    let cached_journal: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(&cached).await.unwrap();
    let cached_sync: i64 = sqlx::query_scalar("PRAGMA synchronous").fetch_one(&cached).await.unwrap();
    assert_eq!(journal, cached_journal);
    assert_eq!(sync, cached_sync);

    println!("\nDaWiki Step 4: changed snapshots with real write guard and history");
    println!("{SAVE_ROUNDS} rounds x {SAVE_SAMPLES} saves/mode/size, {WARMUP_SAVES} warm-up saves/round.");
    println!("Sequential saves, pool size 1, journal_mode {journal}, synchronous {sync}. Durations in us.");
    println!("target_kib,edited_markdown_bytes,mode,samples,mean_us,p50_us,p95_us,p99_us,generation_p50_us,transaction_p50_us");

    for size in SIZES_KIB {
        let base = sample_document(size * 1024);
        let paths: Vec<String> = (0..sqlite::PAGES_PER_SIZE).map(|i| sqlite::page_path(size, i)).collect();
        let mut d_samples = Vec::new();
        let mut p_samples = Vec::new();
        for index in 0..SAVE_ROUNDS {
            let (d, p) = if index % 2 == 0 {
                let d = round(&dynamic, Mode::Dynamic, &paths, &base).await;
                let p = round(&cached, Mode::Pregenerated, &paths, &base).await;
                (d, p)
            } else {
                let p = round(&cached, Mode::Pregenerated, &paths, &base).await;
                let d = round(&dynamic, Mode::Dynamic, &paths, &base).await;
                (d, p)
            };
            d_samples.extend(d);
            p_samples.extend(p);
        }
        verify(&dynamic, &cached, &paths, &base).await;
        let bytes = edited_text(&base, 2).len();
        print_stats(size, bytes, "save_dynamic", &d_samples);
        print_stats(size, bytes, "save_pregenerated", &p_samples);
    }

    for pool in [&dynamic, &cached] {
        let locks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_edit_locks")
            .fetch_one(pool).await.unwrap();
        assert_eq!(locks, 0);
        pool.close().await;
    }
}
