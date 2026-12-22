# Categorie editoriali

## Step 1 — Database

La migrazione `20261222130000_create_categories.sql` crea il catalogo con 29 categorie
iniziali (16 Guide, 4 Servizio, 9 Comunità), le associazioni correnti
(`page_categories`) e quelle delle revisioni (`page_revision_categories`).
Le pagine e revisioni preesistenti non vengono classificate automaticamente.

Le categorie hanno un ID stabile, indipendente dal percorso della pagina e dal
nome della categoria. Le revisioni conservano gli ID, non copie storiche dei
nomi: un'eventuale rinomina del catalogo si riflette anche sulle vecchie revisioni.
Una categoria ancora usata nel presente o nello storico non può essere eliminata.

## Step 2 — Editor e revisioni

Le categorie sono facoltative: un avviso suggerisce di sceglierne almeno una,
ma non blocca un salvataggio senza associazioni. Non fanno parte del Markdown.
L'editor mostra il catalogo raggruppato per Guide, Servizio e Comunità
in un pannello richiudibile, inizialmente chiuso, con il conteggio delle selezioni.

Il campo `metadata.category_ids` del JSON contiene un array di ID interi.
L'omissione (o null) conserva la selezione corrente durante una modifica,
mentre `[]` la azzera esplicitamente. Durante la creazione, l'omissione
equivale a una selezione vuota. Gli ID vengono validati contro il catalogo
sotto la stessa transazione di scrittura del contenuto e delle revisioni.
Le ripetizioni e il diverso ordine degli ID non sono modifiche editoriali.

Ogni revisione, comprese quelle generate da allegati, rinomina e cambio
di stato della pagina, conserva le associazioni correnti. Il ripristino di
una revisione le recupera insieme al testo, al titolo e agli altri metadati.
L'aggiornamento esclusivo dei metadati conserva la cache di rendering e
l'indice riferimenti allegati se validi e se il Markdown non cambia.

Le categorie sono visibili in fondo alla pagina e alle revisioni storiche,
e il confronto evidenzia categorie aggiunte e rimosse.

## Step 3 — Consultazione e gestione del catalogo

- `/~categorie`: indice pubblico raggruppato per Guide, Servizio e Comunità,
  con il numero delle pagine attive associate a ciascuna categoria.
- `/~categoria/NomeCategoria`: elenco pubblico delle pagine correnti, ordinate
  per percorso, senza pagine cestinate, redirect o associazioni esclusivamente
  storiche. Le pagine protette restano consultabili (la protezione è in scrittura).
- `/~gestione-categorie`: staff e admin possono creare categorie, rinominarle,
  cambiare gruppo o eliminare quelle non utilizzate.
- `/~gestione-categorie/{id}`: modulo di modifica e, quando possibile,
  eliminazione della singola categoria.

Le etichette nelle pagine e nelle revisioni storiche sono collegamenti
all'elenco **corrente** della categoria. I nomi con spazi o lettere accentate
sono codificati correttamente nell'indirizzo. La rinomina mantiene l'ID e tutte
le associazioni, non genera revisioni delle pagine e non crea un redirect
dal vecchio indirizzo. Sono ammessi nomi di massimo 100 caratteri (lettere anche
accentate, numeri, spazi, trattini e underscore); le varianti maiuscole/minuscole
dello stesso nome sono rifiutate anche per le lettere accentate italiane.
L'indice comprende anche le categorie con zero pagine.

Nel pannello riservato vengono mostrati separatamente i conteggi delle pagine
attive, cestinate e delle revisioni. L'eliminazione è ammessa soltanto se **tutti**
i conteggi sono zero. Se una categoria è usata solo nelle revisioni storiche,
rimane disponibile per un eventuale ripristino. Le verifiche vengono ripetute
sul server in una transazione di scrittura, insieme alla validazione della
sessione, del ruolo, del token CSRF e del nome/gruppo attesi dal modulo.
Non occorre una nuova migrazione.

Il menu Azioni contiene l'accesso all'indice pubblico e, per staff/admin,
al pannello di gestione. È possibile filtrare per categoria nella [ricerca](ricerca.md).

## Collaudo

Con il server fermo e il database di sviluppo configurato in `.env`:

```bash
python3 tests/category_migrations.py
python3 tests/category_snapshot_sql.py
node tests/editor_metadata_ui.cjs
node tests/edit_lock_ui.cjs
cargo test --locked
```

I test Python e Rust usano database isolati, non quello live. Verificare anche
in Firefox: creazione senza categorie, assegnazione multipla, salvataggio
solo delle categorie, modifiche invarianti, confronto, ripristino e rimozione
di tutte le categorie; verificare entrambi i temi e la modalità mobile.

### Collaudo Step 3

```bash
python3 tests/category_catalog_sql.py
cargo test --locked
cargo build --locked
python3 tests/categories_http.py
```

L'ultimo test avvia il server di collaudo sulla porta 3000 con database e
storage temporanei: fermare prima il server normale. Verifica gli indirizzi
Unicode, le associazioni reali nell'editor, i permessi, il token CSRF, la
gestione del catalogo, i moduli obsoleti e la protezione dello storico.
