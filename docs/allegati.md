# Allegati — modello dati (Step 2)

Branch `feature/attachments`. Decisioni concordate il 15 dicembre 2026.
Questo step aggiunge solo schema, query di base e test. Non implementa né
attiva upload, modifica del renderer, URL HTTP, cestino operativo o interfaccia.

## Identità, proprietà e utilizzo

L'identità pubblica di un allegato è permanente, ad esempio
`/~media/123/settings.png`. Il percorso della pagina proprietaria non fa parte
dell'URL. Sono previsti Markdown standard e HTML sanificato:

```markdown
![Impostazioni video](/~media/123/settings.png)
```

```html
<img src="/~media/123/settings.png" width="600" alt="Impostazioni video">
```

La futura vista Allegati mostrerà i file della pagina proprietaria e le
pagine che li utilizzano, anche ai visitatori non autenticati secondo le
regole di accesso del wiki. Proprietà e utilizzo sono indipendenti.

## Tabelle

| Tabella | Informazioni |
| --- | --- |
| `attachments` | Identificativo autoincrementale, ID della pagina proprietaria, nome, data di creazione, metadati dell'unico file attivo (se presente). |
| `attachment_trash` | File non più pubblicati, collegati all'identità originaria; metadati di caricamento e cestinazione. |
| `attachment_references` | Riferimenti distinti (ID di pagina utilizzatrice, ID di allegato, nome nel relativo URL). Solo pagine correnti, non revisioni. |

- `attachments.id` assegnato automaticamente da SQLite (AUTOINCREMENT, non
  riutilizzare ID esplicitamente). Il nome è unico per pagina proprietaria e
  rimane riservato all'identità, anche senza file attivo.
- L'identità rimane nel database dopo la cestinazione o la cancellazione
  definitiva dei file cestinati: un caricamento con lo stesso nome della stessa
  pagina recupera l'ID. ID e nome non possono essere modificati. I nomi sono
  confrontati esattamente (case-sensitive). La validazione completa dei
  nomi e la codifica/decodifica URL saranno definite nello step di storage.
- La presenza di un file attivo è indicata da `active_storage_key` non NULL.
  Gli altri metadati obbligatori sono tipo MIME, dimensione in byte e data di
  caricamento; l'autore può essere NULL se l'account non esiste più. Non
  pubblichiamo metadati parziali.
- La chiave fisica è un token opaco (64 caratteri esadecimali minuscoli);
  non è il nome pubblico, né un percorso fornito dall'utente, né un hash
  usato per deduplicare. Lo step storage dovrà generare e creare chiavi
  univoche, senza riciclare né sovrascrivere file esistenti.
- Una chiave di storage non può essere contemporaneamente attiva e nel
  cestino. Vincoli UNIQUE e trigger impediscono il riuso tra righe attuali.
- Il cestino può contenere più file scartati con lo stesso nome, ma nessuno
  di questi è servito all'URL pubblico. Non è uno storico binario delle
  revisioni delle pagine: è il solo meccanismo reversibile di sicurezza.
- Una pagina proprietaria con identità di allegati non può essere cancellata
  automaticamente (RESTRICT). Il futuro flusso di eliminazione delle pagine
  dovrà gestire esplicitamente gli allegati, specie quelli condivisi.
- Eliminare una pagina utilizzatrice elimina i suoi riferimenti derivati,
  non i file. Rinominarla non richiede modifiche alle associazioni.

## Comportamento concordato

| Azione | Identità pubblica | File attivo | File nel cestino |
| --- | --- | --- | --- |
| Primo caricamento | Nuovo ID | Nuovo file | Nessuno |
| Sovrascrittura confermata | Stesso ID e nome | Nuovo file | Precedente file attivo |
| Cestinazione | Stesso ID e nome | Nessuno (URL non serve più il file) | Precedente file attivo |
| Nuovo caricamento dopo cestinazione | Stesso ID e nome | Nuovo file | File già scartati restano nel cestino |
| Ripristino | Stesso ID e nome | File recuperato | Eventuale file precedentemente attivo |
| Cancellazione definitiva di un file cestinato | Invariata | Invariato | Solo quel file viene rimosso |

L'URL serve **sempre e solo** l'eventuale file attivo. Le guide che lo usano
mostreranno la nuova immagine senza modificare il Markdown o rigenerare HTML;
la futura route HTTP dovrà gestire cache/validazione del browser. Un'immagine
cestinata normalmente lascia un riferimento non risolvibile finché non viene
ripristinata o ricaricata. Anche le revisioni storiche usano l'immagine
attualmente pubblicata, non uno snapshot binario.

I riferimenti non vengono modificati dalle operazioni sugli allegati. Per
esempio, un'immagine cestinata resta elencata tra i riferimenti di una guida,
anche se non viene più visualizzata. La chiave comprende sia ID sia nome:
il resolver non deve servire un file se il nome nell'URL non coincide.
La tabella dei riferimenti non ha volutamente una FK verso `attachments`:
possiamo registrare anche URL con ID sconosciuto o nome errato, rilevarli
con LEFT JOIN e mantenere il riferimento in caso di rimozione dell'identità.
La FK verso la pagina utilizzatrice è invece obbligatoria.

## Integrazione futura

Il modulo `src/attachments.rs` offre query per risolvere un'identità,
elencare gli allegati di una pagina e i relativi file scartati, trovare le
pagine utilizzatrici, distinguere destinazioni attive da mancanti e
sostituire il set dei riferimenti in una transazione. Non ci sono ancora
chiamate da parte delle route, né riferimenti popolati automaticamente.

- Estrarre riferimenti locali dall'HTML sanificato, non mediante ricerca nel
  Markdown grezzo; aggiornare i riferimenti derivati nella stessa
  transazione del salvataggio/creazione/ripristino; poterli ricostruire.
  Lo schema è compatibile con la cache HTML già esistente.
- Permettere agli utenti comuni operazioni reversibili nel rispetto dei
  permessi di modifica della pagina proprietaria. Solo staff/admin potranno
  fare eliminazioni definitive. Avvisare prima di cestinare o sovrascrivere
  mostrando tutte le guide interessate. Controlli server-side e protezione
  CSRF saranno implementati nelle route; il DB non applica i ruoli.
- La futura gestione storage dovrà prima scrivere e validare il nuovo file
  con una chiave nuova; poi pubblicarne i metadati con una transazione
  SQLite. Per spostare metadati da attivo a cestino (o viceversa) rimuovere
  la chiave dalla riga sorgente prima di inserirla nella destinazione,
  mantenendo l'intera operazione nella stessa transazione. Verificare anche la
  consistenza con modifiche concorrenti e la validità della conferma.
  I file fisici non devono essere sovrascritti né cancellati prima della
  pubblicazione della nuova situazione nel database. Definire
  recupero dei file orfani, cancellazione definitiva e backup congiunto
  del DB e dello storage (incluse immagini cestinate). Le transazioni
  SQLite non sono transazioni filesystem.
- Restano da definire per lo step storage i limiti, i formati MIME ammessi,
  la nomenclatura, la directory configurabile, la verifica del contenuto
  nonché la gestione dei file mancanti. I vincoli SQL non sostituiscono
  tali validazioni. Non viene introdotta alcuna dipendenza in Cargo.

## Collaudo dello Step 2

Con il server fermo, sul branch `feature/attachments` e con
`DATABASE_URL=sqlite://wiki-attachments.db` (copia di lavoro già predisposta):

```bash
cargo check --locked
cargo test --locked
python3 tests/attachment_migrations.py
python3 tests/metadata_migrations.py
python3 tests/render_cache_migrations.py
sqlx migrate run
sqlite3 wiki-attachments.db "PRAGMA integrity_check;"
sqlite3 wiki-attachments.db "PRAGMA foreign_key_check;"
sqlite3 wiki-attachments.db "SELECT name FROM sqlite_schema WHERE type='table' AND name LIKE 'attachment%' ORDER BY name;"
```

I tre script Python usano solo DB temporanei in memoria. La nuova migrazione
non modifica tabelle già esistenti né importa allegati. Dopo la migrazione
devono comparire le tre tabelle, tutte vuote. Il primo PRAGMA restituisce
`ok`, il secondo nessuna riga. Verificare infine avvio e normale consultazione,
modifica e storico delle guide: lo Step 2 non deve cambiare il comportamento
visibile del wiki.

I test simulano solo transizioni di metadati; non testano ancora operazioni
fisiche, autorizzazioni, URL HTTP, estrazione dei riferimenti o cache browser.
