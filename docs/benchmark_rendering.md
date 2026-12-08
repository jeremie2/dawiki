# Benchmark del rendering — Step 1

Esperimento isolato per misurare il costo dell'attuale renderer DaWiki
prima di decidere se memorizzare HTML e TOC pregenerati.

## Esecuzione

Dalla radice del repository, con il server DaWiki fermo e senza altri
carichi significativi:

```sh
rustc --version
cargo --version
uname -srmo
lscpu
cargo test --locked
cargo test --release --locked render_benchmark::compare -- --ignored --nocapture --test-threads=1
```

Per conservare i risultati, in Bash (pipefail evita di nascondere eventuali
errori di Cargo):

```bash
set -o pipefail
cargo test --release --locked render_benchmark::compare -- --ignored --nocapture --test-threads=1 2>&1 | tee benchmark-step1.txt
```

Il test è ignorato nell'esecuzione ordinaria. Non avvia il server, non legge
il file .env e non accede al database. Non richiede nuove dipendenze o
migrazioni. La prima compilazione release può richiedere più tempo del test:
i tempi di compilazione non fanno parte delle misure.

## Metodo

- Sei guide sintetiche riproducibili, di circa 1, 5, 20, 50, 100 e 250 KiB
  (1 KiB = 1024 byte). Le sezioni non vengono troncate e le dimensioni effettive
  sono riportate nell'output.
- Contengono testo, titoli su tre livelli, indice [IND-3], elenchi, tabelle,
  codice, citazioni, link e riferimenti Markdown/HTML a immagini fittizie.
  Non occorre implementare gli allegati: non viene letto alcun file immagine.
- Modalità dynamic: usa la vera funzione render_markdown, includendo parsing,
  generazione e sanificazione del corpo HTML e del TOC.
- Modalità pregenerated_ram_copy: copia in due String possedute HTML e TOC
  già generati dalla medesima funzione, presenti in RAM. Serve solo come
  riferimento isolato per la materializzazione di due stringhe; non è il costo
  della futura lettura SQLite e non rappresenta una richiesta HTTP.
- Per dimensione e modalità: tre serie da 300 misurazioni; prima di ciascuna
  serie 200 ms di riscaldamento non conteggiati. L'ordine delle due modalità
  viene alternato. Raccolta sequenziale in un solo thread.
- Misura a tempo di parete con Instant, in microsecondi, includendo la
  deallocazione del risultato; black_box riduce il rischio che il compilatore
  elimini il lavoro. Il costo del timer non viene sottratto e può essere
  rilevante soprattutto per le copie RAM molto rapide.
- Le dimensioni del corpus e la preparazione dell'HTML non sono misurate
  nella modalità pregenerata. La produzione iniziale ha invece lo stesso
  tipo di costo misurato nella modalità dynamic.

## Output

Le righe dei risultati sono CSV (separatore virgola, decimale punto) e
contengono:

| Campo | Significato |
| --- | --- |
| target_kib | Classe di dimensione del Markdown |
| markdown_bytes | Byte UTF-8 effettivi del Markdown |
| html_bytes | Byte del corpo HTML sanificato |
| toc_bytes | Byte del TOC sanificato |
| mode | dynamic oppure pregenerated_ram_copy |
| samples | 900 campioni per modalità e dimensione |
| mean_us | Media aritmetica dei tempi |
| p50_us, p95_us, p99_us | Percentili sui 900 campioni (metodo nearest rank) |
| round_p50_min_us, round_p50_max_us | Minimo e massimo delle tre mediane, per osservare la variabilità |

I byte sono le lunghezze delle stringhe, non lo spazio occupato da SQLite
su disco. Le misurazioni non sono ancora il throughput HTTP né il costo
CPU del server; non estrapolare direttamente i rapporti tra le due modalità
alle richieste reali. Ripetere l'esperimento se si osservano anomalie.

## Prossimi passi

Conservare output e caratteristiche della macchina assieme alla versione
del codice. In Step 2 confrontare la lettura del Markdown + rendering con
la lettura di HTML e TOC pregenerati, su un database di laboratorio separato,
usando output equivalenti. In Step 3 misurare il percorso HTTP completo,
anche con concorrenza. La scelta architetturale resta aperta.

## Step 2 — Lettura SQLite

```bash
cargo test --locked
cargo test --release --locked render_benchmark::sqlite::compare_sqlite -- --ignored --nocapture --test-threads=1
# Per registrare il risultato:
set -o pipefail
cargo test --release --locked render_benchmark::sqlite::compare_sqlite -- --ignored --nocapture --test-threads=1 2>&1 | tee benchmark-step2.txt
```

Due database su file distinti, creati nella directory temporanea di sistema,
con le migrazioni reali e 60 pagine (10 per dimensione del corpus Step 1).
Entrambi mantengono Markdown e una revisione iniziale Markdown per pagina;
solo il secondo contiene due colonne sperimentali HTML/TOC per le pagine
correnti. Il test non apre il database di lavoro, non legge .env, non
avvia il server e non aggiunge migrazioni al progetto. La directory
temporanea viene eliminata al termine della prova.

Il percorso dynamic legge id, titolo, Markdown e protezione per path
indicizzato, chiude la transazione e renderizza. Il percorso pregenerated
legge id, titolo, HTML, TOC e protezione, senza leggere il Markdown.
Prima del cronometraggio il test verifica l'uguaglianza dei risultati
per ogni percorso. Sono esclusi Tera, HTTP, metadati editoriali, sessioni,
ACL e risorse browser (Step 3). Il test usa un pool SQLx con una
connessione per DB, journal mode DELETE e richieste sequenziali calde:
non è una misurazione di I/O a freddo o della concorrenza. I dieci
percorsi per dimensione contengono una copia dello stesso documento.

Stessa metodologia temporale dello Step 1: 3 x 300 misurazioni per modalità
e dimensione, riscaldamento 200 ms, ordine alternato. Risultati CSV nello
stesso formato, modalità sqlite_dynamic e sqlite_pregenerated. I byte
finali dei due database chiusi sono rilevati sul filesystem: il delta
include la struttura SQLite e non è una stima del database di produzione.
Il costo della scrittura e dell'invalidazione non è ancora misurato;
il costo isolato di generazione è disponibile dallo Step 1.

Se Cargo non rileva i file estratti dallo ZIP (timestamp conservati),
aggiornare le date con:
```bash
touch src/render_benchmark.rs src/render_benchmark/sqlite.rs
```
Verificare la registrazione:
```bash
cargo test --release --locked -- --list | grep render_benchmark
```
Entrambi i test compare e compare_sqlite devono risultare presenti.

## Step 3 — HTTP su loopback, anche concorrente

```bash
touch src/routes/pages.rs src/render_benchmark.rs src/render_benchmark/sqlite.rs src/render_benchmark/http.rs
cargo check --locked
cargo test --locked
cargo test --release --locked -- --list | grep render_benchmark
set -o pipefail
cargo test --release --locked render_benchmark::http::compare_http -- --ignored --nocapture --test-threads=1 2>&1 | tee benchmark-step3.txt
```

Il nuovo handler pregenerato esiste solo nel binario di test
(`#[cfg(test)]`); il normale server non espone questa modalità e continua
a usare Markdown. Entrambe le modalità attraversano la stessa logica
di visualizzazione corrente, compresi transazione, metadati editoriali,
catalogo del supporto, navigazione/permessi del visitatore anonimo e
template Tera. Soltanto la lettura del corpo e il rendering differiscono.

Si riutilizzano corpus e database temporanei dello Step 2, aggiungendo
metadati sintetici (Ubuntu 24.04 e argomento forum) alle pagine correnti
in entrambe le copie. Due listener Axum su porte effimere di
127.0.0.1, nessun accesso al database di lavoro e nessuna nuova
dipendenza. Verifica preventiva di uguaglianza byte per byte delle
risposte HTTP complete per tutte le 60 pagine, fuori dal cronometro.
Ogni risposta misurata deve avere stato 200 e corpo completo della
lunghezza prevista.

Per ciascuna delle 6 dimensioni, 1, 6 e 12 connessioni concorrenti
HTTP/1.1 keep-alive, una richiesta in corso per connessione, 2 serie da
600 richieste per modalità e scenario (43.200 risposte cronometrate).
Riscaldamento di 24 richieste per serie, ordine alternato. Sei worker
Tokio fissi, pool SQLx massimo 8 connessioni per database, journal DELETE,
letture calde e nessuna scrittura durante il carico. Il client è nello
stesso processo del server; il traffico non esce dalla macchina.
La latenza include invio, elaborazione, trasferimento e lettura integrale
della risposta; apertura della connessione fuori dal cronometro.
Nessuno scaricamento di immagini, CSS o JavaScript; niente browser,
compressione o rete esterna. Il server reale non viene avviato.
Il test può richiedere alcuni minuti.

Formato CSV:
- target_kib, concurrency, mode, requests, example_body_bytes.
- wall_seconds: somma dei tempi di parete delle due serie misurate.
- requests_per_second: richieste completate / wall_seconds.
- mean_us, p50_us, p95_us, p99_us: latenza per richiesta, microsecondi.
- process_cpu_ms_per_request: CPU cumulativa user+system del processo
  (client + server + SQLx + Tokio), da /proc/self/stat e getconf CLK_TCK.
  Non è CPU del solo server; NA se indisponibile. Risoluzione limitata dai tick.

La prova isola sostanzialmente il risparmio di elaborazione e il throughput
del percorso di consultazione anonima, non simula utenti con tempi di
lettura umani né tutto il carico reale del wiki. Il confronto sarà
completato dalla misura del costo di salvataggio, prima di decidere la cache.

## Step 4 — Salvataggio delle revisioni

```bash
touch src/render_benchmark.rs src/render_benchmark/save.rs
cargo test --locked
set -o pipefail
cargo test --release --locked render_benchmark::save::compare_save -- --ignored --nocapture --test-threads=1 2>&1 | tee benchmark-step4.txt
```

Due DB temporanei su file, stesse migrazioni e stesse 60 pagine dei test
precedenti. Autore fittizio, metadati editoriali uguali e una revisione
iniziale per pagina. Si misura il nucleo transazionale del salvataggio
di una modifica effettiva del Markdown, non l'intera richiesta HTTP.

Il timer comprende le funzioni reali di consumo del blocco di modifica
e aggiornamento dello snapshot con nuova revisione, il commit e, nella
modalità pregenerata, il rendering HTML/TOC prima della transazione e
un UPDATE aggiuntivo delle due colonne sperimentali nella medesima
transazione. La preparazione del testo, acquisizione del blocco, lettura
dei metadati già validati e scelta della pagina sono fuori timer.
Niente autenticazione HTTP, modifica dei metadati, salvataggi identici,
concorrenza di scritture, ripristino o creazione di nuove pagine nel
benchmark. L'UPDATE aggiuntivo è una scelta sperimentale conservativa:
l'implementazione definitiva potrebbe combinarlo con l'UPDATE
del Markdown e usare altre ottimizzazioni.

Tre serie da 30 modifiche misurate per modalità e dimensione, precedute
da 10 salvataggi di riscaldamento per serie; percorsi a rotazione, ordine
alternato. In tutto 1080 salvataggi cronometrati e 360 di riscaldamento.
Ogni pagina arriva a 13 revisioni, inclusa quella iniziale. Si verifica
fuori timer che il testo corrente e le revisioni attese esistano in
entrambe le copie, che i metadati dell'ultima revisione siano preservati,
che la cache corrisponda esattamente al rendering del Markdown finale e
che non rimangano blocchi. Si rilevano journal_mode e synchronous.
Nessun database di lavoro, modifica al renderer o dipendenza aggiuntiva.

Output CSV in microsecondi: mean_us, p50_us, p95_us, p99_us del salvataggio
completo e mediane separate di generazione e transazione. Le mediane
separate non sono additive. P99 con 90 campioni ha una risoluzione limitata
e coincide con il massimo nel metodo nearest rank. Il costo di scrittura
dipende dal filesystem temporaneo e dalla configurazione SQLite, quindi
non è automaticamente una stima del server reale.
