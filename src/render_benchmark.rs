//! Step 1: isolated Markdown rendering benchmark.
//! Run with: cargo test --release --locked render_benchmark::compare -- --ignored --nocapture --test-threads=1

use crate::markdown::{RenderedMarkdown, render_markdown};
use std::hint::black_box;
use std::time::{Duration, Instant};

const SIZES_KIB: [usize; 6] = [1, 5, 20, 50, 100, 250];
const ROUNDS: usize = 3;
const SAMPLES_PER_ROUND: usize = 300;
const WARMUP: Duration = Duration::from_millis(200);

// Complete, deterministic sections. References are synthetic; no files are read.
fn section(n: usize) -> String {
    format!(
        r#"# Verifica {n}

Questa procedura descrive la configurazione di Ubuntu. Consultare
la [guida relativa ai driver](/Hardware/Video/Amd) prima di procedere.
Verificare che il sistema sia **aggiornato** e conservare una copia
delle impostazioni.

## Installazione {n}

1. Aprire il terminale.
2. Digitare il comando indicato.
3. Controllare il risultato.

~~~bash
sudo apt update
apt list --installed
~~~

| Opzione | Valore |
| --- | --- |
| Driver | predefinito |
| Modalità | automatica |

### Controlli {n}

- Controllare le impostazioni.
- Riavviare se necessario.
- Annotare eventuali errori.

> **Nota:** controllare la compatibilità della versione in uso.

![Impostazioni](/Hardware/Video/Amd/impostazioni_{n}.png)

<img src="/Hardware/Video/Amd/driver_{n}.png" alt="Driver" width="320" loading="lazy">

"#
    )
}

fn sample_document(target_bytes: usize) -> String {
    let mut markdown = String::from("[IND-3]\n\n");
    let mut n = 1;
    loop {
        let block = section(n);
        if markdown.len() + block.len() > target_bytes && n > 1 {
            break;
        }
        markdown.push_str(&block);
        n += 1;
    }

    // Fill the small remainder with complete prose paragraphs, not truncated markup.
    while markdown.len() < target_bytes {
        markdown.push_str("Per ulteriori verifiche, consultare la documentazione della comunità.\n\n");
    }
    markdown
}

fn pregenerated_copy(rendered: &RenderedMarkdown) -> RenderedMarkdown {
    // A deliberately isolated baseline: owned strings already in RAM.
    // It does not simulate SQLite, HTTP, templates or cache invalidation.
    RenderedMarkdown {
        html: rendered.html.clone(),
        toc_html: rendered.toc_html.clone(),
    }
}

fn measure_round(mut operation: impl FnMut() -> RenderedMarkdown) -> Vec<Duration> {
    let start = Instant::now();
    while start.elapsed() < WARMUP {
        drop(black_box(operation()));
    }

    let mut samples = Vec::with_capacity(SAMPLES_PER_ROUND);
    for _ in 0..SAMPLES_PER_ROUND {
        let start = Instant::now();
        // Keep the result observable to the optimizer; include deallocation.
        drop(black_box(operation()));
        let elapsed = start.elapsed();
        samples.push(elapsed);
    }
    samples
}

fn percentile(sorted: &[Duration], percent: usize) -> f64 {
    // Nearest rank: ceil(p * n / 100), using 1-based ranks.
    let rank = (percent * sorted.len()).div_ceil(100);
    sorted[rank - 1].as_secs_f64() * 1_000_000.0
}

fn round_median(samples: &[Duration]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    percentile(&sorted, 50)
}

fn print_summary(
    size_kib: usize,
    markdown_bytes: usize,
    rendered: &RenderedMarkdown,
    mode: &str,
    mut samples: Vec<Duration>,
    medians: &[f64],
) {
    samples.sort_unstable();
    let mean_us = samples.iter().map(Duration::as_secs_f64).sum::<f64>()
        * 1_000_000.0
        / samples.len() as f64;
    let min_median = medians.iter().copied().fold(f64::INFINITY, f64::min);
    let max_median = medians.iter().copied().fold(0.0, f64::max);
    println!(
        "{size_kib},{markdown_bytes},{},{},{mode},{},{mean_us:.3},{:.3},{:.3},{:.3},{min_median:.3},{max_median:.3}",
        rendered.html.len(),
        rendered.toc_html.len(),
        samples.len(),
        percentile(&samples, 50),
        percentile(&samples, 95),
        percentile(&samples, 99),
    );
}

#[test]
#[ignore = "manual performance benchmark; run in release mode"]
fn compare() {
    assert!(
        !cfg!(debug_assertions),
        "Eseguire il benchmark con --release"
    );

    println!(
        "\nDaWiki Step 1: {} rounds x {} samples/mode/size, {} ms warm-up/round",
        ROUNDS,
        SAMPLES_PER_ROUND,
        WARMUP.as_millis()
    );
    println!("All durations in microseconds (us), sizes in bytes unless labelled KiB.");
    println!("target_kib,markdown_bytes,html_bytes,toc_bytes,mode,samples,mean_us,p50_us,p95_us,p99_us,round_p50_min_us,round_p50_max_us");

    for size_kib in SIZES_KIB {
        let markdown = sample_document(size_kib * 1024);
        let rendered = render_markdown(&markdown).expect("Rendering del campione fallito");

        // Verify that the representative features actually reached the output.
        assert!(!rendered.toc_html.is_empty());
        assert!(rendered.html.contains("heading-paragraph-0"));
        assert!(rendered.html.contains("<table"));
        assert!(rendered.html.contains("<pre"));
        assert!(rendered.html.contains("<img"));
        let copy = pregenerated_copy(&rendered);
        assert_eq!(copy.html, rendered.html);
        assert_eq!(copy.toc_html, rendered.toc_html);
        drop(copy);

        let mut dynamic = Vec::with_capacity(ROUNDS * SAMPLES_PER_ROUND);
        let mut pregenerated = Vec::with_capacity(ROUNDS * SAMPLES_PER_ROUND);
        let mut dynamic_medians = Vec::with_capacity(ROUNDS);
        let mut pregenerated_medians = Vec::with_capacity(ROUNDS);

        for round in 0..ROUNDS {
            let render = || {
                render_markdown(black_box(markdown.as_str()))
                    .expect("Rendering del campione fallito")
            };
            let copy = || pregenerated_copy(black_box(&rendered));

            // Alternate the order to mitigate systematic warm-cache/order effects.
            let (d, p) = if round % 2 == 0 {
                let d = measure_round(render);
                let p = measure_round(copy);
                (d, p)
            } else {
                let p = measure_round(copy);
                let d = measure_round(render);
                (d, p)
            };
            dynamic_medians.push(round_median(&d));
            pregenerated_medians.push(round_median(&p));
            dynamic.extend(d);
            pregenerated.extend(p);
        }

        print_summary(
            size_kib,
            markdown.len(),
            &rendered,
            "dynamic",
            dynamic,
            &dynamic_medians,
        );
        print_summary(
            size_kib,
            markdown.len(),
            &rendered,
            "pregenerated_ram_copy",
            pregenerated,
            &pregenerated_medians,
        );
    }
}

mod sqlite;
mod http;
mod save;
