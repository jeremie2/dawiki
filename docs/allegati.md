# Allegati — modello dati, storage e pubblicazione (Step 2, 3A e 3B)

Branch `feature/attachments`. Decisioni concordate il 15 dicembre 2026.
Lo Step 2 ha aggiunto schema, query di base e test. Lo Step 3A (vedi in fondo)
introduce lo storage e la lettura HTTP pubblica. Lo Step 3B aggiunge
la validazione e la pubblicazione transazionale, inclusa la sovrascrittura
conservativa. Non sono ancora presenti route HTTP di upload, modifiche del
renderer, le funzioni esplicite del cestino o l'interfaccia.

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
  Lo Step 3B valida le immagini prima di pubblicarle e aggiunge la
  dipendenza image. I vincoli SQL non sostituiscono tali validazioni.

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
di esito incerto. Nessuna route chiama ora la primitiva di scrittura; la usa il
servizio di pubblicazione introdotto nello Step 3B.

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
del file. Lo Step 3B aggiunge il decoder con limiti, la verifica del contenuto,
metadati derivati dal contenuto effettivo, controllo dei permessi e la
pubblicazione transazionale del file validato. Prima di esporre l'upload
HTTP serviranno inoltre autenticazione di sessione, CSRF, limiti multipart
e controlli di frequenza/quota. Lo Step 3A non aveva modificato Cargo.toml,
Cargo.lock o lo schema.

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


## Step 3B — Validazione e pubblicazione

Il modulo `src/attachment_publication.rs` introduce il servizio interno
`publish`, ancora **non collegato a una route HTTP**. Non modifica
la cache HTML, il Markdown, le revisioni o gli utilizzi correnti.

### Validazione

Aggiunta a Cargo la crate Rust `image` 0.25.10 con sole feature
`png`, `jpeg`, `gif`, `webp` (default features disabilitate).
Usiamo un decoder esistente, non una verifica basata soltanto su magic bytes.

- Nome valido secondo la stessa politica del resolver HTTP.
- Dimensione compressa non nulla ed entro `ATTACHMENTS_MAX_BYTES`
  (predefinito 10 MiB).
- Il formato individuato, l'estensione e la firma devono concordare.
  Sono rifiutati anche i comuni casi di terminatore mancante o di dati
  appesi dopo il terminatore (per WebP si verifica la lunghezza RIFF).
- Decodifica dei pixel per PNG statico, JPEG, GIF e WebP, anche animati
  per GIF/WebP. APNG è per ora escluso; SVG e altri formati restano esclusi.
- Massimo 8192 pixel per lato e 16 777 216 pixel complessivi per immagine.
  Per animazioni, massimo 120 fotogrammi e 67 108 864 pixel cumulativi
  del canvas; non si accumulano in memoria tutti i fotogrammi.
- Limite di allocazione del decoder 256 MiB per operazione e al massimo
  due operazioni di validazione/scrittura in parallelo. Il limite di
  allocazione di `image` è best effort per alcuni codec, non una garanzia
  assoluta di memoria o CPU. Il lavoro bloccante si svolge fuori dai worker
  asincroni, mantenendo il permesso del semaforo anche se il chiamante
  interrompe l'attesa.
- Si conserva il file originale validato (nessuna ricompressione, nessuna
  perdita di qualità). Non si tratta di un antivirus né di una rimozione
  completa di metadati o di una garanzia che ogni byte sia significativo
  per il decoder. Mantenere anche le protezioni della route di lettura.

La route di upload futura dovrà limitare il corpo *prima* di raccogliere
i dati in memoria, autenticare e proteggere da CSRF, e prevedere limiti
di frequenza/quota; il semaforo non è un limite globale alla memoria di
richieste in attesa. I formati/limiti sono scelte iniziali prudenziali,
da rivedere alla luce delle immagini effettive del wiki.

### Autorizzazione e conferma

Il chiamante deve passare l'ID dell'utente realmente autenticato, non
un ID fornito dal form. Il servizio verifica il ruolo attuale in SQLite
e i permessi sulla pagina proprietaria, prima del lavoro costoso e poi
nuovamente all'interno della transazione di scrittura. Utenti comuni
possono pubblicare su pagine non protette; staff/admin anche su
pagine protette. La futura sospensione/blocco degli account dovrà
essere integrata anche in questo servizio.

Il servizio accetta uno stato atteso:
- `ExpectedAttachment::Empty`: nuovo nome o identità senza file attivo.
  Se un'immagine attiva è comparsa in seguito, ritorna un conflitto.
- `ExpectedAttachment::Replace { attachment_id, active_storage_key }`:
  sostituzione esplicitamente confermata per l'identità e il contenuto
  che l'utente aveva consultato. Il servizio confronta entrambi con lo
  stato effettivo. Una conferma obsoleta ritorna un conflitto, senza
  sovrascrivere una modifica intervenuta nel frattempo.

La futura interfaccia mostrerà le pagine utilizzatrici prima della
conferma. Il token di conferma deve essere associato a questa specifica
identità/chiave (non basta un booleano `overwrite=true`); non usare mai
un token ricevuto dal client come percorso fisico. Il gestore HTTP
dovrà distinguere un conflitto (409) da un errore interno.

### Pubblicazione conservativa e coerenza

1. Controllare formato, dimensione e permessi; verificare lo stato
   atteso prima di spendere risorse.
2. Decodificare; scrivere una nuova chiave fisica confermata da
   `store`, che non modifica mai un file preesistente.
3. Acquisire una transazione SQLite `BEGIN IMMEDIATE`, serializzando
   le scritture concorrenti; ricontrollare permessi e stato atteso.
4. Creare un'identità solo se non esiste ancora, altrimenti riutilizzare
   quella esistente.
5. Aggiornare i metadati attivi e, se presente un file precedente,
   inserirne chiave, tipo, dimensione, autore e data originali nel
   cestino insieme all'autore e alla data di cestinazione. La vecchia
   chiave viene liberata dalla riga attiva prima di inserirla nel cestino
   (vincoli dello Step 2).
6. Commit. L'URL rimane identico. Le richieste successive alla
   pubblicazione leggono il nuovo file; richieste già in corso possono
   ancora terminare con il vecchio contenuto.

Se un errore si verifica prima del commit, si tenta di rimuovere soltanto
la nuova chiave dopo un rollback confermato (oppure se la transazione
non è mai iniziata). Se commit/rollback hanno esito incerto, la richiesta
viene cancellata o il processo si arresta, non si cancella il nuovo file:
potrebbe essere necessario riconciliare gli orfani. Questo comportamento
privilegia la conservazione dei file. Un audit/ripristino offline degli
orfani e la cancellazione definitiva verranno progettati separatamente;
la primitiva `discard_unpublished` non è una funzione di cancellazione
degli allegati. Per evitare gare con upload in corso, qualunque futuro
audit con rimozione dovrà essere effettuato a server fermo. Lo storage
e il DB devono essere salvati congiuntamente.

Nessuna nuova migrazione. Non sono ancora implementate la cestinazione
volontaria, il ripristino o l'eliminazione definitiva in questo servizio.

### Collaudo dello Step 3B

Eseguire una prima volta Cargo **senza** `--locked` per risolvere la
nuova dipendenza e generare il lockfile, quindi tornare ai comandi
consueti:

```bash
cargo check
git diff --stat Cargo.lock
cargo tree -p image
cargo test --locked
cargo build --locked
# Server normale fermo
python3 tests/media_http.py
python3 tests/attachment_migrations.py
```

Conservare e committare il Cargo.lock generato, insieme al Cargo.toml,
dopo il collaudo. Il pacchetto di modifiche non include un Cargo.lock
generato a mano.

I nuovi test Rust verificano i quattro formati, i GIF/WebP animati,
il rifiuto di APNG, file falsi/troncati, estensioni, limiti, permessi,
pubblicazione, conservazione dell'originale e dei suoi metadati
nel cestino, URL invariato, riutilizzo di identità inattiva, riferimenti
invariati, rollback con errore SQL forzato e conferme concorrenti.
I test usano database SQLite e storage temporanei, separati dal DB
di lavoro. Non è stato aggiunto nessun endpoint per caricare immagini
dal browser, quindi l'interfaccia rimane invariata.
