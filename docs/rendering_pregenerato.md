# Rendering pregenerato

Decisione del 9 dicembre 2026, dopo i quattro benchmark del branch
`experiment/render-benchmark`: pregenerare il corpo HTML e il TOC
sanificati della sola pagina corrente, mantenendo Markdown canonico.
Lo storico delle revisioni continua a contenere solo il Markdown
(e i metadati già previsti). Il normale rendering storico resta dinamico.

**Aggiornamento Step 4C1 degli allegati (16 dicembre 2026):** la versione
2 introduce l'indice dei riferimenti. Il bundle derivato include anche `attachment_references`,
aggiornato atomicamente insieme a HTML e TOC. Il comando di rigenerazione
ricostruisce anche l'indice degli utilizzi, senza alterare dati editoriali.
I numeri 1 nei precedenti esempi storici si riferiscono alla prima
implementazione; gli esempi con versione 2 documentano lo Step 4C1.

**Versione corrente: 3 (19 dicembre 2026).** La sanificazione conserva
l'allineamento delle colonne Markdown. Rigenerare il bundle completo
(HTML, TOC e riferimenti agli allegati) con il server fermo:
`cargo run --release --locked -- --rebuild-render-cache`.
Non occorre alcuna migrazione; i dati editoriali e le revisioni restano invariati.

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

## Step 3 — Consultazione della cache

La vista pubblica della pagina corrente, inclusa la home, usa la
cache solo quando `render_version` coincide con `RENDER_VERSION`
e corpo/TOC sono entrambi non NULL. Un TOC vuoto è valido.

Una sola query seleziona condizionalmente le colonne: in caso di
cache valida restituisce HTML e TOC, non il testo Markdown; altrimenti
restituisce esclusivamente Markdown. Metadati e catalogo continuano
a essere letti nella stessa transazione; l'eventuale rendering
dinamico avviene dopo il commit. Il risultato della cache deve essere
stato prodotto dal renderer server-side già sanificato: non si
riapplica il sanitizer a ogni richiesta.

La vista del sorgente legge sempre solo Markdown e lo mostra con
escaping. Le revisioni storiche continuano a usare il loro Markdown.
Sessioni, permessi, metadati editoriali, scadenze del supporto Ubuntu
e template restano dinamici, anche in caso di cache valida.

Nessuna scrittura durante la consultazione, anche quando la cache è
assente oppure obsoleta. La rigenerazione delle pagine esistenti
verrà affrontata nello Step 4. Non modificare direttamente Markdown
o HTML in un DB reale senza rispettare il contratto della cache.

### Collaudo dello Step 3

```bash
cargo check --locked
cargo test --locked
cargo run --locked
```

Aprire una pagina già pregenerata nello Step 2 e una pagina precedente
ancora senza cache; verificare contenuto, TOC, menu Azioni, metadati,
sorgente e revisioni. Provare anche la home e la visualizzazione con
e senza login. Il numero di cache valide non aumenta semplicemente
consultando le pagine:

```bash
sqlite3 wiki-pregenerated.db "SELECT count(*) AS pages, count(CASE WHEN render_version=1 THEN 1 END) AS cached FROM pages;"
```

I test integrati isolati confrontano byte per byte l'intera risposta
cache hit/fallback. Usano inoltre marcatori innocui in un DB di test
per dimostrare la scelta effettiva del ramo, il rifiuto della cache
di versione diversa, la correttezza del sorgente e dello storico,
i permessi dinamici, l'assenza di scritture e gli output vuoti.

## Step 4 — Rigenerazione e invalidazione

La manutenzione è un comando esplicito, non una richiesta HTTP e
non un'operazione automatica eseguita all'avvio o durante le letture.
Usare il database previsto da `DATABASE_URL` (controllare `.env`
e eventuali variabili d'ambiente); arrestare prima tutti i processi
DaWiki che lo utilizzano e conservare una copia di sicurezza.

```bash
cargo run --release --locked -- --rebuild-render-cache
```

Il comando applica le eventuali migrazioni pendenti come il normale
avvio, poi rigenera esclusivamente le cache mancanti o di una versione
diversa dalla corrente. Non carica template e non avvia il server.
Legge una lista di ID e tratta un solo Markdown per volta; usa lo
stesso renderer sanificato delle normali scritture. L'UPDATE riguarda
solo HTML, TOC e render_version e verifica che il Markdown sia ancora
quello preparato. Nessuna revisione, modifica dei timestamp editoriali,
cambio dei metadati o consumo dei blocchi. Le singole scritture sono
atomiche e ogni pagina aggiornata resta valida anche se il processo
si interrompe. Ripetendo il comando si riparte dalle cache mancanti.

La normale esecuzione non riscrive cache già valide; per verificarle
e ricostruirle tutte, anche della versione corrente, usare esplicitamente:

```bash
cargo run --release --locked -- --rebuild-render-cache --force
```

Il risultato riporta versione, pagine selezionate, cache rigenerate,
pagine saltate (variate/scomparse/già aggiornate), cache ancora
mancanti/obsolete. Uscita non zero in caso di errore o cache mancanti
al termine; in modalità force anche se sono state saltate pagine.
Con il server fermo non sono attese pagine saltate.

### Invalidazione quando cambia il renderer

Quando una modifica del parser, sanitizer, TOC o relative dipendenze
può cambiare HTML/TOC, incrementare `RENDER_VERSION` in
`src/render_cache.rs` insieme alla modifica. Non è una versione
editoriale né richiede una nuova migrazione SQL. La nuova versione
di DaWiki ignora immediatamente le cache di versione diversa e usa
il rendering dinamico sicuro. Prima di riavviare il server aggiornato
è consigliato il comando di rigenerazione, usando il nuovo binario.
Non far coesistere binari con diverse versioni del renderer sul DB.
In futuro, un cambio delle regole sugli allegati che influisce sugli
URL renderizzati seguirà lo stesso contratto.

### Collaudo dello Step 4

```bash
cargo check --locked
cargo test --locked
# Fermare il server prima della rigenerazione.
cargo run --release --locked -- --rebuild-render-cache
cargo run --release --locked -- --rebuild-render-cache
```

Sul DB di prova con 25 pagine e una cache valida, attendersi 24
rigenerate al primo comando, zero al secondo; nessuna mancante.
Il comando non deve avviare il server.

```bash
sqlite3 wiki-pregenerated.db "SELECT count(*) AS pages, count(CASE WHEN render_version=1 THEN 1 END) AS cached FROM pages;"
sqlite3 wiki-pregenerated.db "SELECT count(*) AS revisions FROM page_revisions;"
sqlite3 wiki-pregenerated.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

Poi riavviare DaWiki e verificare le guide pregenerate.
La suite Rust aggiunge verifiche di selezione, idempotenza, force,
protezione contro una modifica concorrente, conservazione editoriale,
sanificazione e ripresa dopo errore.
