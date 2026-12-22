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
L'editor mostra il catalogo raggruppato per Guide, Servizio e Comunità.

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
e il confronto evidenzia categorie aggiunte e rimosse. Le etichette non sono
ancora cliccabili: gli elenchi pubblici, la gestione del catalogo da parte di
staff/admin e i filtri di ricerca appartengono agli step successivi.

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
