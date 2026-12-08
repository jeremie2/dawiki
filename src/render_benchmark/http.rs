//! Step 3: real HTTP/1.1 over loopback, full page handler and Tera response.

use super::{SIZES_KIB, percentile, sqlite};
use crate::{app_state::AppState, routes::pages};
use axum::{Router, routing::get};
use sqlx::SqlitePool;
use std::{
    fs,
    net::SocketAddr,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};
use tera::Tera;

const CONCURRENCIES: [usize; 3] = [1, 6, 12];
const HTTP_ROUNDS: usize = 2;
const REQUESTS: usize = 600;
const WARMUP_REQUESTS: usize = 24;
const POOL_CONNECTIONS: u32 = 8;
const TIMEOUT: Duration = Duration::from_secs(120);
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

// Synthetic editorial metadata on both databases, so the real handler loads
// the Ubuntu support catalog as it would for a documented guide.
async fn add_metadata(pool: &SqlitePool) {
    sqlx::query("UPDATE pages SET forum_topic_id = 12345")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO page_ubuntu_releases (page_id, version)
                 SELECT id, '24.04' FROM pages")
        .execute(pool).await.unwrap();
}

struct Server {
    address: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn server(pool: SqlitePool, pregenerated: bool) -> Server {
    let state = Arc::new(AppState {
        database: pool,
        tera: Tera::new("templates/**/*").unwrap(),
    });
    let app = if pregenerated {
        Router::new().route("/{*path}", get(pages::view_page_pregenerated))
    } else {
        Router::new().route("/{*path}", get(pages::view_page))
    }.with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Server { address, task }
}

// Small HTTP/1.1 client for our local Axum Html responses. Keep-alive with one
// in-flight request per connection. No compression, pipelining or browser assets.
struct Client {
    stream: BufReader<TcpStream>,
    line: String,
    body: Vec<u8>,
}

impl Client {
    async fn connect(address: SocketAddr) -> Self {
        let stream = TcpStream::connect(address).await.unwrap();
        stream.set_nodelay(true).unwrap();
        Self { stream: BufReader::new(stream), line: String::new(), body: Vec::new() }
    }

    async fn get(&mut self, path: &str) -> &[u8] {
        let request = format!(
            "GET /{path} HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nAccept-Encoding: identity\r\n\r\n"
        );
        self.stream.get_mut().write_all(request.as_bytes()).await.unwrap();
        self.line.clear();
        assert!(self.stream.read_line(&mut self.line).await.unwrap() > 0);
        assert!(self.line.starts_with("HTTP/1.1 200 "), "{}", self.line);
        let mut length = None;
        loop {
            self.line.clear();
            assert!(self.stream.read_line(&mut self.line).await.unwrap() > 0);
            if self.line == "\r\n" {
                break;
            }
            if let Some((name, value)) = self.line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
                assert!(!name.eq_ignore_ascii_case("transfer-encoding"),
                    "Unexpected transfer encoding in local benchmark");
            }
        }
        let length = length.expect("Expected Content-Length for fixed-size HTML body");
        assert!(length > 0 && length <= MAX_BODY_BYTES);
        self.body.resize(length, 0);
        self.stream.read_exact(&mut self.body).await.unwrap();
        &self.body
    }
}

// CPU time is combined process time: Axum, Tokio, SQLx and benchmark client.
// Linux /proc/self/stat fields 14 and 15, after the process name (field 2).
fn cpu_ticks() -> Option<u64> {
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let user: u64 = fields.get(11)?.parse().ok()?;
    let system: u64 = fields.get(12)?.parse().ok()?;
    user.checked_add(system)
}

fn ticks_per_second() -> Option<f64> {
    let output = Command::new("getconf").arg("CLK_TCK").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let hz: f64 = std::str::from_utf8(&output.stdout).ok()?.trim().parse().ok()?;
    (hz > 0.0).then_some(hz)
}

struct Batch {
    samples: Vec<Duration>,
    wall: Duration,
    ticks: Option<u64>,
}

// Connections are opened outside the measured interval, reused in every worker.
// Wall-time starts before scheduling the workers and ends after the last body.
async fn batch(
    address: SocketAddr,
    paths: Arc<Vec<String>>,
    concurrency: usize,
    requests: usize,
    expected_len: usize,
) -> Batch {
    assert_eq!(requests % concurrency, 0);
    let mut clients = Vec::with_capacity(concurrency);
    for _ in 0..concurrency {
        clients.push(Client::connect(address).await);
    }
    let mut tasks = JoinSet::new();
    let cpu_start = cpu_ticks();
    let start = Instant::now();
    for (worker, mut client) in clients.into_iter().enumerate() {
        let paths = Arc::clone(&paths);
        tasks.spawn(async move {
            let count = requests / concurrency;
            let mut samples = Vec::with_capacity(count);
            for i in 0..count {
                let path = &paths[(i * concurrency + worker) % paths.len()];
                let start = Instant::now();
                let body = client.get(path).await;
                assert_eq!(body.len(), expected_len);
                std::hint::black_box(body);
                samples.push(start.elapsed());
            }
            samples
        });
    }
    let mut samples = Vec::with_capacity(requests);
    while let Some(result) = tasks.join_next().await {
        samples.extend(result.unwrap());
    }
    let wall = start.elapsed();
    let ticks = cpu_ticks().zip(cpu_start).and_then(|(end, start)| end.checked_sub(start));
    assert_eq!(samples.len(), requests);
    Batch { samples, wall, ticks }
}

async fn run_round(
    address: SocketAddr,
    paths: Arc<Vec<String>>,
    concurrency: usize,
    expected_len: usize,
) -> Batch {
    tokio::time::timeout(TIMEOUT, async {
        batch(address, Arc::clone(&paths), concurrency, WARMUP_REQUESTS, expected_len).await;
        batch(address, paths, concurrency, REQUESTS, expected_len).await
    }).await.expect("HTTP benchmark round timed out")
}

fn report(size: usize, concurrency: usize, mode: &str, body_bytes: usize,
          rounds: Vec<Batch>, hz: Option<f64>) {
    let wall: Duration = rounds.iter().map(|batch| batch.wall).sum();
    let total_ticks = rounds.iter().try_fold(0_u64, |sum, batch| sum.checked_add(batch.ticks?));
    let mut samples: Vec<Duration> = rounds.into_iter().flat_map(|batch| batch.samples).collect();
    samples.sort_unstable();
    let count = samples.len();
    let mean_us = samples.iter().map(Duration::as_secs_f64).sum::<f64>() * 1e6 / count as f64;
    let rps = count as f64 / wall.as_secs_f64();
    let cpu_ms_req = total_ticks.zip(hz)
        .map(|(ticks, hz)| format!("{:.3}", ticks as f64 / hz * 1000.0 / count as f64))
        .unwrap_or_else(|| "NA".to_string());
    println!("{size},{concurrency},{mode},{count},{body_bytes},{:.3},{rps:.2},{mean_us:.3},{:.3},{:.3},{:.3},{cpu_ms_req}",
        wall.as_secs_f64(), percentile(&samples, 50), percentile(&samples, 95), percentile(&samples, 99));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "manual HTTP performance benchmark; run in release mode"]
async fn compare_http() {
    assert!(!cfg!(debug_assertions), "Eseguire con --release");
    let lab = sqlite::LabDir::new();
    let dynamic = sqlite::database_with_connections(&lab.0.join("dynamic.db"), POOL_CONNECTIONS).await;
    let cached = sqlite::database_with_connections(&lab.0.join("pregenerated.db"), POOL_CONNECTIONS).await;
    sqlite::seed(&dynamic, &cached).await;
    add_metadata(&dynamic).await;
    add_metadata(&cached).await;

    let dynamic_server = server(dynamic.clone(), false).await;
    let cached_server = server(cached.clone(), true).await;
    let hz = ticks_per_second();
    println!("\nDaWiki Step 3: loopback HTTP/1.1, 6 Tokio workers, {POOL_CONNECTIONS} max SQLite connections per server");
    println!("Anonymous views with editorial metadata; {HTTP_ROUNDS} rounds x {REQUESTS} requests per mode/size/concurrency.");
    println!("CPU time includes server AND client; not server-only. Body read completely, keep-alive.");
    println!("target_kib,concurrency,mode,requests,example_body_bytes,wall_seconds,requests_per_second,mean_us,p50_us,p95_us,p99_us,process_cpu_ms_per_request");

    for size in SIZES_KIB {
        let paths = Arc::new((0..sqlite::PAGES_PER_SIZE).map(|i| sqlite::page_path(size, i)).collect::<Vec<_>>());

        // Verify each full rendered HTML response before the timed runs.
        let mut d = Client::connect(dynamic_server.address).await;
        let mut p = Client::connect(cached_server.address).await;
        let mut body_len = 0;
        for path in paths.iter() {
            let (a, b) = tokio::time::timeout(TIMEOUT, async {
                (d.get(path).await.to_vec(), p.get(path).await.to_vec())
            }).await.unwrap();
            assert_eq!(a, b, "HTML discrepancy for {path}");
            assert!(std::str::from_utf8(&a).unwrap().contains("guide-metadata-bar"));
            if body_len == 0 { body_len = a.len(); }
            assert_eq!(a.len(), body_len, "Corpus page lengths vary unexpectedly");
        }
        drop((d, p));

        for concurrency in CONCURRENCIES {
            let mut d_rounds = Vec::new();
            let mut p_rounds = Vec::new();
            for round in 0..HTTP_ROUNDS {
                let (d, p) = if round % 2 == 0 {
                    let d = run_round(dynamic_server.address, Arc::clone(&paths), concurrency, body_len).await;
                    let p = run_round(cached_server.address, Arc::clone(&paths), concurrency, body_len).await;
                    (d, p)
                } else {
                    let p = run_round(cached_server.address, Arc::clone(&paths), concurrency, body_len).await;
                    let d = run_round(dynamic_server.address, Arc::clone(&paths), concurrency, body_len).await;
                    (d, p)
                };
                d_rounds.push(d);
                p_rounds.push(p);
            }
            report(size, concurrency, "http_dynamic", body_len, d_rounds, hz);
            report(size, concurrency, "http_pregenerated", body_len, p_rounds, hz);
        }
    }

    // Stop both test listeners before closing the temporary databases.
    dynamic_server.task.abort();
    cached_server.task.abort();
    dynamic.close().await;
    cached.close().await;
}
