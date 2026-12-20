# Ciclo di vita delle pagine — Step 1

## Cestinazione e ripristino

Le pagine cestinate rimangono pubbliche allo stesso URL. Il cestino delle pagine
(`/~cestino`, raggiungibile da Azioni) è un elenco generato dal database.
Da Azioni sulla pagina, staff e admin possono aprire la conferma di cestinazione
o di ripristino dal cestino. La motivazione della cestinazione è facoltativa,
pubblica, su una sola riga (max 250 unità UTF-16), come i commenti editoriali.
Al ripristino si può lasciare un commento nello storico.

Lo stato è indipendente dai metadati Ubuntu e dalla protezione della pagina.
Cestinazione e ripristino non spostano la pagina o i file. Il renderer rimane
alla versione 3: non serve rigenerare la cache.

| Operazione su pagina cestinata | Visitatore | Utente | Staff | Admin |
| --- | --- | --- | --- | --- |
| Lettura, sorgente, storico e allegati pubblici | sì | sì | sì | sì |
| Modifica, restore di una revisione, gestione allegati | no | no | sì | sì |
| Cestinazione / ripristino dal cestino | no | no | sì | sì |

La protezione originale continua a valere dopo il ripristino. Una modifica
dello staff o il ripristino di un vecchio snapshot non recupera automaticamente
una pagina dal cestino. I riferimenti agli allegati condivisi rimangono validi.

## Schema e concorrenza

La migrazione 20261219190000 aggiunge a `pages`:

- `trashed_at` (NULL = pagina normale), `trashed_by` (FK utente con SET NULL);
- `trash_reason` (facoltativa); i campi di stato vengono azzerati al ripristino;
- `write_restricted`, colonna **virtuale** derivata dalla protezione o dallo stato
  di cestinazione. È usata da tutti i controlli in scrittura, incluse le lease,
  il restore editoriale, le operazioni sugli allegati e le loro anteprime private.

Per ampliare il CHECK di `page_revisions.revision_kind` si ricostruiscono
la tabella delle revisioni e quella dipendente delle associazioni Ubuntu,
preservandone ID, dati, vincoli e indici, senza disattivare le foreign key.
Le 16 migrazioni originali non cambiano. I nuovi tipi sono `trash` e
`restore` (quest'ultimo indica il recupero dal cestino, non da una revisione).
I due eventi sono snapshot con autore, data e commento, visibili nello storico
e in ModificheRecenti; non entrano nei suggerimenti dei commenti editoriali.
Il timestamp di ultima modifica della pagina avanza a ogni evento,
come per gli allegati.

GET `/~stato-pagina/{path}`: conferma, senza mutazioni.
POST alla stessa route: azione esplicita, ID stabile, revisione corrente e
token CSRF dedicato alla sessione e alla pagina. Si acquisisce una transazione
BEGIN IMMEDIATE, si ricontrollano ruolo, identità, revisione, stato e lock:
anche un lock dello stesso operatore impedisce l'operazione se ancora attivo.
La scrittura e la registrazione della revisione sono atomiche. Un evento
successivo rende obsolete le conferme e gli editor aperti in precedenza;
le revisioni dei soli allegati continuano invece a non invalidare una lease
editoriale. Se un'operazione è respinta basta riaprire la conferma dalla pagina.

## Collaudo

1. Server fermo, backup coerente di DB e directory allegati. Applicare la patch
   al branch `feature/page-lifecycle`. Verificare che .env punti al DB e allo
   storage di prova, separati dal progetto precedente.
2. `cargo check --locked` e `cargo test --locked`.
3. `python3 tests/page_lifecycle_migrations.py` (DB temporanei, SQLite puro).
4. `cargo build --locked`, server normale fermo:
   `python3 tests/page_lifecycle_http.py` (server dedicato sulla porta 3000,
   DB e storage temporanei). Anche `python3 tests/attachments_http.py`
   e `python3 tests/media_http.py` per regressioni sugli allegati.
5. Applicare la nuova migrazione con `sqlx migrate run` o avviare DaWiki.
   Il database deve ora avere 17 migrazioni. Controllare:

   ```sh
   sqlite3 wiki-lifecycle.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
   sqlite3 wiki-lifecycle.db "SELECT render_version,count(*) FROM pages GROUP BY render_version;"
   sqlite3 wiki-lifecycle.db "SELECT path,trashed_at,trashed_by,trash_reason,write_restricted FROM pages WHERE trashed_at IS NOT NULL;"
   ```

6. Nel browser, controllare il menu Azioni con standard e staff/admin,
   cestinare una pagina anche con allegati condivisi, provare modifica/storico/
   sorgente/elenco allegati con standard e staff, controllare il cestino,
   modificare la guida come staff, ripristinarla e verificarne l'accessibilità.
   Provare con due browser un lock attivo, poi rilasciarlo e ripetere l'operazione.
   Controllare anche una pagina protetta prima e dopo il ripristino.

## Fuori da questo step

Nessuna rinomina, cancellazione definitiva, riassegnazione degli allegati,
ricerca/categorie, svuotamento automatico o operazione su più pagine.
La futura ricerca ordinaria dovrà escludere `trashed_at IS NOT NULL`.


## Eliminazione definitiva (step 3B)

La voce **Elimina definitivamente pagina** nel menu Azioni consente allo
staff/admin di cancellare una pagina normale oppure cestinata. La pagina
iniziale è esclusa. Prima della conferma vengono mostrati gli effetti su
redirect, sottopagine e allegati. Le sottopagine non sono eliminate e i
redirect verso la pagina sono rimossi. Gli allegati condivisi restano
pubblicati agli stessi indirizzi; gli altri file di proprietà sono cestinati
nell'archivio senza rimozione fisica. Vedere [Archivio allegati](archivio_allegati.md)
per vincoli, permessi, funzionamento della transazione e collaudo.
