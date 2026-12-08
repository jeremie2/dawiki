//! Step 2: compare the two SQLite read paths on isolated file-backed databases.

use super::{
    RenderedMarkdown, ROUNDS, SAMPLES_PER_ROUND, SIZES_KIB, WARMUP, black_box,
    print_summary, render_markdown, round_median, sample_document,
};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(super) const PAGES_PER_SIZE: usize = 10;

#[derive(Clone, Copy)]
enum Mode {
    Dynamic,
    Pregenerated,
}

// Only remove the fresh directory successfully created by this test.
pub(super) struct LabDir(pub(super) PathBuf);

impl LabDir {
    pub(super) fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "dawiki-render-benchmark-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("Cannot create isolated benchmark directory");
        Self(path)
    }
}

impl Drop for LabDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("Cannot remove benchmark directory {:?}: {error}", self.0);
        }
    }
}

async fn database(path: &Path) -> SqlitePool {
    database_with_connections(path, 1).await
}

pub(super) async fn database_with_connections(path: &Path, max_connections: u32) -> SqlitePool {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Delete);

    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections)
        .connect_with(options)
        .await
        .expect("Cannot open isolated benchmark database");
    sqlx::migrate!().run(&pool).await.unwrap();
    pool
}

pub(super) fn page_path(size: usize, index: usize) -> String {
    format!("Benchmark/Guida-{size}-{index}")
}

pub(super) async fn seed(dynamic: &SqlitePool, cached: &SqlitePool) {
    // Experimental schema only; no migration is added to the application.
    sqlx::query("ALTER TABLE pages ADD COLUMN html TEXT NOT NULL DEFAULT ''")
        .execute(cached).await.unwrap();
    sqlx::query("ALTER TABLE pages ADD COLUMN toc_html TEXT NOT NULL DEFAULT ''")
        .execute(cached).await.unwrap();

    let mut dtx = dynamic.begin().await.unwrap();
    let mut ctx = cached.begin().await.unwrap();
    for size in SIZES_KIB {
        let markdown = sample_document(size * 1024);
        let rendered = render_markdown(&markdown).unwrap();
        for index in 0..PAGES_PER_SIZE {
            let path = page_path(size, index);
            let title = format!("Guida {size} - {index}");

            sqlx::query("INSERT INTO pages (path, title, markdown) VALUES (?, ?, ?)")
                .bind(&path).bind(&title).bind(&markdown)
                .execute(&mut *dtx).await.unwrap();
            sqlx::query(
                "INSERT INTO pages (path, title, markdown, html, toc_html)
                 VALUES (?, ?, ?, ?, ?)"
            )
                .bind(&path).bind(&title).bind(&markdown)
                .bind(&rendered.html).bind(&rendered.toc_html)
                .execute(&mut *ctx).await.unwrap();
        }
    }

    // One initial Markdown revision per page in both databases. No cached history.
    let revision_sql =
        "INSERT INTO page_revisions (page_id, revision_number, title, markdown)
         SELECT id, 1, title, markdown FROM pages";
    sqlx::query(revision_sql).execute(&mut *dtx).await.unwrap();
    sqlx::query(revision_sql).execute(&mut *ctx).await.unwrap();
    dtx.commit().await.unwrap();
    ctx.commit().await.unwrap();
}

struct Page {
    id: i64,
    title: String,
    is_protected: i64,
    rendered: RenderedMarkdown,
}

async fn read_page(pool: &SqlitePool, path: &str, mode: Mode) -> Page {
    let mut tx = pool.begin().await.unwrap();
    match mode {
        Mode::Dynamic => {
            // Same columns and lookup as the actual page-body read.
            let (id, title, markdown, is_protected): (i64, String, String, i64) =
                sqlx::query_as(
                    "SELECT id, title, markdown, is_protected FROM pages WHERE path = ?"
                )
                .bind(path).fetch_one(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            let rendered = render_markdown(&markdown).unwrap();
            Page { id, title, is_protected, rendered }
        }
        Mode::Pregenerated => {
            // No Markdown read: it remains stored for editors and history.
            let (id, title, html, toc_html, is_protected):
                (i64, String, String, String, i64) = sqlx::query_as(
                    "SELECT id, title, html, toc_html, is_protected FROM pages WHERE path = ?"
                )
                .bind(path).fetch_one(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            Page { id, title, is_protected, rendered: RenderedMarkdown { html, toc_html } }
        }
    }
}

async fn measure(pool: &SqlitePool, paths: &[String], mode: Mode) -> Vec<Duration> {
    let start = Instant::now();
    let mut i = 0;
    while start.elapsed() < WARMUP {
        drop(black_box(read_page(pool, &paths[i % paths.len()], mode).await));
        i += 1;
    }

    let mut samples = Vec::with_capacity(SAMPLES_PER_ROUND);
    for i in 0..SAMPLES_PER_ROUND {
        let path = &paths[i % paths.len()];
        let start = Instant::now();
        drop(black_box(read_page(pool, black_box(path.as_str()), mode).await));
        samples.push(start.elapsed());
    }
    samples
}

#[tokio::test]
#[ignore = "manual SQLite performance benchmark; run in release mode"]
async fn compare_sqlite() {
    assert!(!cfg!(debug_assertions), "Eseguire con --release");

    let lab = LabDir::new();
    let dynamic_path = lab.0.join("dynamic.db");
    let cached_path = lab.0.join("pregenerated.db");
    let dynamic = database(&dynamic_path).await;
    let cached = database(&cached_path).await;

    seed(&dynamic, &cached).await;

    let sqlite_version: String = sqlx::query_scalar("SELECT sqlite_version()")
        .fetch_one(&dynamic).await.unwrap();
    println!("\nDaWiki Step 2: SQLite {sqlite_version}, {} pages, one initial revision each",
        SIZES_KIB.len() * PAGES_PER_SIZE);
    println!("{} rounds x {} samples/mode/size, {} ms warm-up/round",
        ROUNDS, SAMPLES_PER_ROUND, WARMUP.as_millis());
    println!("Sequential warm reads, pool size 1, journal_mode DELETE, durations in us.");
    println!("target_kib,markdown_bytes,html_bytes,toc_bytes,mode,samples,mean_us,p50_us,p95_us,p99_us,round_p50_min_us,round_p50_max_us");

    for size in SIZES_KIB {
        let paths: Vec<String> = (0..PAGES_PER_SIZE).map(|i| page_path(size, i)).collect();
        let markdown = sample_document(size * 1024);
        let rendered = render_markdown(&markdown).unwrap();

        // Validate equality outside the timed section, for every test path.
        for path in &paths {
            let d = read_page(&dynamic, path, Mode::Dynamic).await;
            let p = read_page(&cached, path, Mode::Pregenerated).await;
            assert_eq!(d.id, p.id);
            assert_eq!(d.title, p.title);
            assert_eq!(d.is_protected, p.is_protected);
            assert_eq!(d.rendered.html, p.rendered.html);
            assert_eq!(d.rendered.toc_html, p.rendered.toc_html);
            assert_eq!(d.rendered.html, rendered.html);
            assert_eq!(d.rendered.toc_html, rendered.toc_html);
        }

        let mut d_samples = Vec::with_capacity(ROUNDS * SAMPLES_PER_ROUND);
        let mut p_samples = Vec::with_capacity(ROUNDS * SAMPLES_PER_ROUND);
        let mut d_medians = Vec::with_capacity(ROUNDS);
        let mut p_medians = Vec::with_capacity(ROUNDS);

        for round in 0..ROUNDS {
            let (d, p) = if round % 2 == 0 {
                let d = measure(&dynamic, &paths, Mode::Dynamic).await;
                let p = measure(&cached, &paths, Mode::Pregenerated).await;
                (d, p)
            } else {
                let p = measure(&cached, &paths, Mode::Pregenerated).await;
                let d = measure(&dynamic, &paths, Mode::Dynamic).await;
                (d, p)
            };
            d_medians.push(round_median(&d));
            p_medians.push(round_median(&p));
            d_samples.extend(d);
            p_samples.extend(p);
        }

        print_summary(size, markdown.len(), &rendered, "sqlite_dynamic", d_samples, &d_medians);
        print_summary(size, markdown.len(), &rendered, "sqlite_pregenerated", p_samples, &p_medians);
    }

    // On-disk size after closing both databases, not just string lengths.
    dynamic.close().await;
    cached.close().await;
    let d_bytes = fs::metadata(&dynamic_path).unwrap().len();
    let p_bytes = fs::metadata(&cached_path).unwrap().len();
    println!("storage,mode,bytes");
    println!("storage,sqlite_dynamic,{d_bytes}");
    println!("storage,sqlite_pregenerated,{p_bytes}");
    println!("storage,extra_bytes,{}", i128::from(p_bytes) - i128::from(d_bytes));
}
