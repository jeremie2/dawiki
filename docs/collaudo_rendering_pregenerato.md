# Collaudo finale del rendering pregenerato

**Data:** 9 dicembre 2026. Branch `feature/pregenerated-rendering`, base
`main` (36e22618a6b6416f3e940c5ed14aeb959bbc624d).
Lo Step 5 aggiunge solo test e documentazione, nessun cambiamento
al comportamento dell'applicazione.

## 1. Risultati già confermati dall'autore

- [x] Migrazione: 24 pagine, 0 cache iniziali, integrity_check OK.
- [x] Scrittura e ripristino: test Rust OK; pagina ProvaPregenerazione
      con versione 1, lunghezze 105/468/184 (caratteri SQLite).
- [x] Consultazione: 25 pagine, una cache, nessuna scrittura su lettura.
- [x] Rigenerazione: 24 cache generate, nessuna saltata o mancante;
      25 pagine su 25 con versione 1.

I numeri si riferiscono al database di sviluppo, non ai benchmark
sintetici né al wiki reale. I quattro benchmark rimangono nel branch
`experiment/render-benchmark`.

## 2. Ultime verifiche automatiche

A server fermo, verificare che `.env` e l'eventuale variabile
DATABASE_URL puntino a `wiki-pregenerated.db`, non ai database storici.

```bash
git branch --show-current
git status
cargo check --locked
cargo test --locked
python3 tests/metadata_migrations.py
python3 tests/render_cache_migrations.py
node tests/editor_metadata_ui.cjs
node tests/edit_lock_ui.cjs
node tests/wiki_index_ui.cjs
cargo build --release --locked
python3 tests/render_cache_cli.py wiki-pregenerated.db
```

L'ultimo test usa il binario release vero con una copia privata e
temporanea del DB, ottenuta con l'API di backup SQLite. Il DB originale
è aperto in sola lettura. Non avvia il server; simula cache mancanti,
obsolete e corrotte **solo sulla copia**. Verifica idempotenza,
ricostruzione e force, uguaglianza byte per byte di HTML/TOC, uguaglianza
dei dati in tutte le tabelle (escluse le tre colonne cache), integrità e
foreign keys. È destinato al piccolo database di sviluppo, usa 120 s
di timeout per invocazione e richiede almeno due pagine già pregenerate.

```bash
sqlite3 wiki-pregenerated.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
sqlite3 wiki-pregenerated.db "SELECT version, success FROM _sqlx_migrations ORDER BY version;"
sqlite3 wiki-pregenerated.db "SELECT count(*) AS pages, count(CASE WHEN render_version=1 AND html IS NOT NULL AND toc_html IS NOT NULL THEN 1 END) AS cached FROM pages;"
```

Attesi: integrità OK, nessuna violazione, 13 migrazioni riuscite e
tutte le pagine in cache. Il warning HOME_PAGE_PATH inutilizzata è
preesistente e non è un errore.

## 3. Checklist manuale conclusiva

Non duplicare prove già effettuate se l'esito è stato verificato.
Con `cargo run --locked` su DB di prova:

- [ ] Home e una guida preesistente: indice, link, immagini già
      eventualmente referenziate (la gestione allegati è ancora futura),
      codice, tabelle, barra metadati.
- [ ] Menu Azioni, navigazione e protezione pagina da anonimo e
      autenticato; controllo di un utente normale e staff/admin.
- [ ] Sorgente Markdown, storico, diff e ripristino; il TOC di una
      revisione deve riferirsi al testo di quella revisione.
- [ ] Una modifica del Markdown e una dei soli metadati; salvataggio
      identico non incrementa le revisioni.
- [ ] Due utenti: blocco di modifica e annullamento senza regressioni.
- [ ] Verifica visiva desktop e telefono, tema chiaro e scuro.

## 4. Prima del merge

La copia di collaudo non è un sostituto del backup. Conservare i tre
database separati; non committare file .env, database o backup.
Preparare una copia di sicurezza con il server fermo in una
directory privata fuori dal repository, ad esempio:

```bash
test -f wiki-pregenerated.db || exit 1
backup_dir=$(mktemp -d "$HOME/dawiki-premerge.XXXXXX")
sqlite3 wiki-pregenerated.db ".backup '$backup_dir/wiki-pregenerated.db'"
sqlite3 "$backup_dir/wiki-pregenerated.db" "PRAGMA integrity_check;"
printf '%s\n' "$backup_dir"
```

Fermarsi se uno dei comandi non riesce. Conservare il percorso del
backup e i database precedenti intatti. Non eseguire il merge finché
il collaudo non è confermato dall'autore.

La procedura per il deploy comprende migrazioni e
`--rebuild-render-cache` prima di riavviare la versione aggiornata.
Rilevare le prestazioni su filesystem persistente e su corpus realistico
prima della produzione. Il test locale non è una certificazione di
sicurezza o delle prestazioni del server reale.
