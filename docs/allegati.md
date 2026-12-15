# Allegati — modello dati e storage (Step 2 e 3A)

Branch `feature/attachments`. Decisioni concordate il 15 dicembre 2026.
Lo Step 2 ha aggiunto schema, query di base e test. Lo Step 3A (vedi in fondo)
introduce lo storage e la lettura HTTP pubblica, ma non ancora upload,
modifiche del renderer, cestino operativo o interfaccia.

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
la route HTTP gestisce la cache mediante no-store (Step 3A). Un'immagine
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
sostituire il set dei riferimenti in una transazione. La route di lettura usa la query di risoluzione; i riferimenti non sono ancora
popolati automaticamente.

- Estrarre riferimenti locali dall'HTML sanificato, non mediante ricerca nel
  Markdown grezzo; aggiornare i riferimenti derivati nella stessa
  transazione del salvataggio/creazione/ripristino; poterli ricostruire.
  Lo schema è compatibile con la cache HTML già esistente.
- Permettere agli utenti comuni operazioni reversibili nel rispetto dei
  permessi di modifica della pagina proprietaria. Solo staff/admin potranno
  fare eliminazioni definitive. Avvisare prima di cestinare o sovrascrivere
  mostrando tutte le guide interessate. Controlli server-side e protezione
  CSRF saranno implementati nelle route; il DB non applica i ruoli.
- La futura gestione storage dovrà prima validare e scrivere il nuovo file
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
- Lo Step 3A definisce limiti, formati MIME iniziali, nomenclatura, directory
  configurabile e comportamento di lettura quando i file mancano.
  Resta da implementare la validazione completa del contenuto prima
  della pubblicazione nello Step 3B. I vincoli SQL non sostituiscono
  tali validazioni. Lo Step 3A non introduce dipendenze in Cargo.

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


## Step 3A — Storage fisico e lettura pubblica

Il modulo `src/media_storage.rs` gestisce file privati, utilizzando come
nome fisico esclusivamente la chiave casuale a 64 caratteri già prevista
dal modello. Il nome pubblico non è mai usato per comporre un percorso.
La gestione dei file usa il filesystem locale, non una directory esposta
tramite ServeDir.

### Configurazione

Variabili facoltative in `.env` (non sostituire il file locale con
`.env.example`):

```dotenv
ATTACHMENTS_DIR=attachments-data/wiki-attachments
ATTACHMENTS_MAX_BYTES=10485760
```

In assenza delle variabili, la directory è `attachments-data` e la
dimensione massima di caricamento è 10 MiB. Il limite configurabile è
espresso in byte, da 1 byte a 64 MiB inclusi; la lettura ha
un proprio tetto assoluto di 64 MiB, affinché abbassare il limite di
caricamento non nasconda immagini già pubblicate. La directory è creata
all'avvio (non durante un comando di manutenzione della cache HTML).
Usare una directory dedicata distinta per ogni database; il percorso
predefinito e tutte le sue sottodirectory sono esclusi da Git. Se si
sceglie una directory differente, escluderla esplicitamente da Git.

La directory deve stare fuori da `static/`, e non contenerla. Il controllo
usa percorsi canonici, anche quando si configura un alias simbolico.
Lo storage è fidato a livello OS: deve essere sotto controllo dell'utente
di servizio, non scrivibile da altri utenti locali e non pubblicato
da un altro server web. Su Linux i nuovi file e le nuove directory sono
creati rispettivamente con permessi 0600 e 0700 (l'operatore deve
controllare i permessi di directory preesistenti).

### Salvataggio e lettura

La primitiva di scrittura assegna una chiave mediante OsRng, crea il file
in esclusiva (`create_new`), scrive e sincronizza il contenuto e, su Unix,
la directory. Non sovrascrive i file già presenti. Un errore di scrittura
tenta di rimuovere il nuovo file parziale. Un arresto improvviso può
lasciare un file orfano: non è pubblicato finché non è registrato nel DB.
Le future operazioni di pubblicazione e recupero degli orfani devono
gestire questo caso; non si deve eliminare un file dopo un commit SQL
di esito incerto. Nessuna route chiama ora la primitiva di scrittura.

Il GET `/~media/{id}/{file_name}` cerca ID e nome esatti in SQLite,
legge solo la chiave attiva, verifica che il file sia regolare (non
un collegamento simbolico), che la dimensione sia quella registrata e
che tipo MIME, estensione e firma iniziale concordino. I file mancanti
o le identità inattive restituiscono 404; metadati o file incoerenti
restituiscono 500. Il contenuto non viene cercato nel cestino. Il lavoro
sincrono di lettura viene eseguito fuori dai worker asincroni.

La route imposta Content-Type da una lista chiusa, nosniff, CSP
restrittiva e Cache-Control: no-store anche per gli errori gestiti dalla
route. In questo primo step il file è letto in memoria entro un limite;
si potrà valutare streaming e caching condizionale in seguito.

Proposte adottate come impostazioni iniziali: estensioni PNG, JPG/JPEG, GIF
e WebP (anche maiuscole); nome ASCII di massimo 255 byte, composto da
lettere, numeri, punti, trattini e underscore, senza punto iniziale.
SVG escluso. Il controllo della firma non è una validazione completa
del file. Prima di esporre un upload HTTP nello Step 3B serviranno
un decoder di immagini con limiti di risorse, la verifica del contenuto,
metadati derivati dal contenuto effettivo, autenticazione e controlli
server-side, e la pubblicazione transazionale del file validato. Anche
le dipendenze del decoder saranno valutate in quello step.
Non è stato modificato Cargo.toml, Cargo.lock o lo schema.
Lo Step 3A non aggiunge una funzione di caricamento utilizzabile dagli utenti.

### Collaudo dello Step 3A

```bash
cargo check --locked
cargo test --locked
cargo build --locked

# Fermare il server normale: usa temporaneamente la porta 3000.
python3 tests/media_http.py

git check-ignore attachments-data/wiki-attachments/
```

I nuovi test Rust usano directory temporanee e SQLite in memoria; il
test HTTP avvia il binario contro un database e uno storage temporanei
separati, poi li rimuove e termina il proprio server. Non modificano il
database di lavoro. Lo smoke test carica direttamente fixture locali
nel database temporaneo e nello storage, simulando le future operazioni
di pubblicazione (non è una procedura da usare nel wiki reale).
Non serve eseguire una nuova migrazione. All'avvio del server normale
si verifica la creazione della directory configurata e il normale
funzionamento del sito.
