# Flusso delle pagine

## Due percorsi, una sola sorgente

Markdown e metadati editoriali sono i dati persistenti. L'anteprima JavaScript non viene salvata.

```text
Editor -> marked + tag speciali + DOMPurify -> anteprima locale
       -> JSON { path, markdown, comment, metadata, ... } -> Axum -> SQLite
SQLite -> render_markdown() -> HTML + indice -> Tera -> pagina
       -> escaping Tera -> sorgente letterale
```

`savePage()` invia il percorso, il testo, il commento facoltativo e l'oggetto dei metadati. `SavePagePayload` deserializza questi campi per la creazione. Per la modifica, `EditPagePayload` in `src/routes/editing.rs` riceve anche id della pagina, revisione di partenza, token del blocco e CSRF. Il pannello dei metadati invia sempre `metadata` con versioni e URL del forum, anche se vuoti. Il backend accetta ancora richieste che omettono l'oggetto per compatibilità (vedi [metadati.md](metadati.md)). Le route verificano autenticazione e, in modifica, protezione della pagina e validità del blocco. Il titolo della nuova pagina deriva dall'ultimo segmento del percorso. I parametri SQL sono associati con `.bind()`, non concatenati alla query.

## Lettura e rendering

`view_page_by_path()` recupera titolo, Markdown, protezione e, per la vista normale, i metadati nella stessa transazione di lettura. Se sono indicate versioni Ubuntu, legge anche il catalogo nella transazione per derivare lo stato del supporto standard, Pro/ESM oppure obsoleto. La barra dei metadati viene resa da Tera prima di `site-main`, solo quando è presente almeno un valore; non compare nel sorgente o nello storico. Titolo e breadcrumb sono raggruppati nella colonna sinistra della riga delle azioni. `render_markdown()` restituisce due stringhe temporanee (`html` e `toc_html`). `page_view_context()` costruisce i dati per Tera, inclusi i breadcrumb; il contesto di navigazione dipende dalla sessione. Il template usa `safe` soltanto per i risultati HTML già sanificati dal parser. UBU e FORUM non sono più tag speciali: solo IND e le sue varianti restano nel Markdown.

## Sorgente Markdown

`GET /~sorgente/Hardware/Video` usa la stessa ricerca della pagina pubblicata, senza invocare il parser. Il parametro `show_source` seleziona il template. `page_source.html` è un template autonomo, senza intestazione, menu o breadcrumb. Il collegamento nel menu Azioni apre una nuova scheda (`target="_blank"` e `rel="noopener"`). Il testo è contenuto in `pre`, con carattere monospaziato e colori ereditati da `wiki.css`. Le righe lunghe vanno a capo solo visivamente; il sorgente resta invariato e può essere selezionato con Ctrl+A. Tera applica l'escaping automatico ai template `.html`: per esempio `<img>` diventa `&lt;img&gt;` nella risposta e appare come testo nel browser. Non usare `safe` su `markdown`. La vista è pubblica come la pagina normale; la protezione attuale limita le modifiche, non la lettura. Eventuali future ACL di lettura dovranno valere per entrambe le viste.

## Migrazione e compilazione

La migrazione `20261129150000_remove_stored_html.sql` elimina le colonne derivate `html` e `toc_html`. Non modifica le migrazioni già applicate. Prima di applicare una migrazione distruttiva conviene fare un backup SQLite.

`sqlx::migrate!()` incorpora le migrazioni nella compilazione. `build.rs` segnala a Cargo di osservare la directory `migrations`. Se un file copiato da uno ZIP conserva una data vecchia e Cargo non ricompila, `touch` sul sorgente aggiornato può risolvere il problema senza eliminare le dipendenze compilate.

## Limiti attuali

La sanificazione dell'anteprima e quella server usano librerie diverse: la parità non è garantita per ogni input. Lo storico delle revisioni è descritto in [revisioni.md](revisioni.md). Il blocco delle modifiche concorrenti è descritto in [blocchi_modifica.md](blocchi_modifica.md). Non esistono ancora una gestione degli allegati o una cache HTML. L'eventuale cache HTML dovrà riguardare il Markdown; lo stato dei nuovi metadati di supporto è derivato al momento della lettura, indipendentemente dall'HTML.
