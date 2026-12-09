# Rendering pregenerato

Decisione del 9 dicembre 2026, dopo i quattro benchmark del branch
`experiment/render-benchmark`: pregenerare il corpo HTML e il TOC
sanificati della sola pagina corrente, mantenendo Markdown canonico.
Lo storico delle revisioni continua a contenere solo il Markdown
(e i metadati già previsti). Il normale rendering storico resta dinamico.

## Step 1 — Schema della cache

La migrazione `20261209100000_add_render_cache.sql` aggiunge a `pages`:

| Colonna | Tipo | Significato |
| --- | --- | --- |
| `html` | TEXT nullable | Corpo HTML sanificato |
| `toc_html` | TEXT nullable | Indice dei contenuti sanificato |
| `render_version` | INTEGER nullable | Versione del renderer/cache, intero positivo |

Stati ammessi: tutte e tre le colonne NULL (cache assente), oppure
due stringhe testuali e un numero di versione positivo. Le stringhe
vuote sono valide (ad esempio per un TOC assente). SQLite rifiuta
una combinazione parziale tramite CHECK. La versione non è il numero
di revisione della pagina: serve a riconoscere output prodotto da
una versione precedente del renderer.

La migrazione non genera HTML e non altera i dati precedenti. Il
codice attuale continua a leggere e renderizzare Markdown; le nuove
colonne non vengono utilizzate in questo step.

## Contratto per gli step successivi

- Generare HTML e TOC con il renderer server-side già sanificato.
- Aggiornare cache, snapshot e revisione (se dovuta) nella stessa
  transazione; nessuna revisione per una modifica senza cambiamenti.
- La sola rigenerazione della cache non altera Markdown, metadati,
  timestamp editoriali o storico. Il CHECK tutela la forma della cache,
  non la sua corrispondenza con il Markdown: questa va assicurata dal
  codice e dai test, anche per futuri import/scritture.
- Lettura della cache solo se completa e della versione corrente;
  altrimenti fallback al rendering dinamico sicuro. Prevedere
  rigenerazione delle pagine esistenti e invalidazione controllata.
- Non memorizzare l'intera risposta HTTP, metadati editoriali derivati,
  permessi o sessioni nella cache. Gli allegati restano separati.

## Collaudo dello Step 1

Usare il database di prova `wiki-pregenerated.db`, già copiato a
server fermo, con `DATABASE_URL` corrispondente in `.env`.
Non eseguire il test sul database originale.

```bash
python3 tests/render_cache_migrations.py
python3 tests/metadata_migrations.py
cargo check --locked
cargo test --locked
cargo run --locked
```

Dopo l'avvio (che applica le migrazioni), da un altro terminale:

```bash
sqlite3 wiki-pregenerated.db "PRAGMA table_info(pages);"
sqlite3 wiki-pregenerated.db "SELECT count(*) AS pages, count(render_version) AS cached FROM pages;"
sqlite3 wiki-pregenerated.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

Atteso: tre nuove colonne; cached = 0 (nessun backfill ancora);
integrity_check = ok, foreign_key_check senza righe. Verificare che
visualizzazione, modifica e storico di una pagina funzionino ancora.

## Step 2 — Scrittura della cache

`src/render_cache.rs` introduce `RENDER_VERSION = 1` e
`PreparedRender`: lega il Markdown esatto al risultato di
`render_markdown` (corpo e TOC già sanificati). Nessun HTML fornito
dal client viene accettato come cache.

- Creazione e modifica: preparazione prima della transazione SQLite,
  dopo i controlli preliminari di autenticazione; il normale controllo
  del lease e dei permessi di modifica rimane obbligatorio.
- Ripristino: preparazione dalla revisione letta **dentro** la
  transazione protetta dal guard esistente. È intenzionalmente una
  piccola eccezione al rendering fuori transazione: il ripristino è
  meno frequente e così non richiede una lettura anticipata duplicata
  o un nuovo protocollo di verifica dello snapshot.
- Creazione: INSERT della pagina con Markdown, HTML, TOC e versione;
  inserimento della prima revisione e dei metadati nello stesso commit.
- Modifica e ripristino: UPDATE unico dello snapshot e della cache,
  quindi eventuali metadati e nuova revisione nello stesso commit.
  Se qualcosa fallisce la transazione annulla tutte queste scritture
  (incluso il consumo del lease).
- Una modifica dei soli metadati produce la revisione prevista,
  con lo stesso HTML/TOC se il Markdown non cambia. Un salvataggio
  identico non cambia la cache né la revisione né updated_at; il
  lease viene comunque consumato come prima. La preparazione
  anticipata può calcolare anche un output poi non usato.
- Le pagine preesistenti non modificate restano senza cache fino
  alla rigenerazione programmata. La consultazione è ancora dinamica;
  l'HTML nella cache non viene letto da alcun handler in Step 2.

### Collaudo dello Step 2

```bash
cargo check --locked
cargo test --locked
cargo run --locked
```

Creare una guida di prova, con `[IND-3]` e titoli di almeno due livelli,
modificarla, salvare senza modifiche, ripristinare la prima revisione.
Dopo ogni passo controllare il numero di revisione nell'interfaccia e
le colonne cache (sostituire il percorso con quello di prova):

```bash
sqlite3 wiki-pregenerated.db "SELECT path, render_version, length(markdown), length(html), length(toc_html) FROM pages WHERE path='ProvaPregenerazione';"
sqlite3 wiki-pregenerated.db "SELECT r.revision_number, length(r.markdown) FROM page_revisions r JOIN pages p ON p.id=r.page_id WHERE p.path='ProvaPregenerazione' ORDER BY r.revision_number;"
sqlite3 wiki-pregenerated.db "SELECT count(*) AS pages, count(render_version) AS cached FROM pages;"
sqlite3 wiki-pregenerated.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

La nuova pagina deve avere render_version = 1, HTML e TOC non NULL
(lunghezza zero ammessa). Salvataggio senza modifiche: nessuna nuova
revisione. Ripristino effettivo: nuova revisione e cache coerente con
il testo ripristinato. La suite contiene inoltre test integrati reali
di equivalenza, sanificazione, no-op e rollback di create/edit/restore.
