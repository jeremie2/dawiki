# Allegati — modello dati, storage, pubblicazione, vista ed editor (Step 2, 3A, 3B, 4A, 4B e 4C1)

Branch `feature/attachments`. Decisioni concordate il 15 dicembre 2026.
Lo Step 2 ha aggiunto schema, query di base e test. Lo Step 3A (vedi in fondo)
introduce lo storage e la lettura HTTP pubblica. Lo Step 3B aggiunge
la validazione e la pubblicazione transazionale, inclusa la sovrascrittura
conservativa. Lo Step 4A collega il caricamento di nuovi file alla
vista di servizio pubblica. Lo Step 4B integra il caricamento e
l'inserimento delle immagini nell'editor. Lo Step 4C1 traccia i riferimenti
delle guide correnti. La conferma di sovrascrittura e le funzioni esplicite
del cestino restano negli step successivi.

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
ATTACHMENTS_MAX_BYTES=2097152
```

In assenza delle variabili, la directory è `attachments-data` e la
dimensione massima di caricamento è 2 MiB. Il limite configurabile è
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
di esito incerto. La primitiva di scrittura è chiamata dal servizio di pubblicazione
introdotto nello Step 3B, ora collegato al caricamento HTTP nello Step 4A.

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
pubblicazione transazionale del file validato. Lo Step 4A collega l'upload HTTP con autenticazione di sessione,
CSRF e limiti multipart. Prima della messa in produzione restano
da scegliere e implementare controlli di frequenza/quota persistenti. Lo Step 3A non aveva modificato Cargo.toml,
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
`publish`, originariamente non collegato a una route HTTP e ora
usato dallo Step 4A per i nuovi caricamenti. Non modifica
la cache HTML, il Markdown o gli utilizzi correnti. Dal ritocco dello Step 4A
registra anche una revisione per ogni pubblicazione riuscita.

### Validazione

Aggiunta a Cargo la crate Rust `image` 0.25.10 con sole feature
`png`, `jpeg`, `gif`, `webp` (default features disabilitate).
Usiamo un decoder esistente, non una verifica basata soltanto su magic bytes.

- Nome valido secondo la stessa politica del resolver HTTP.
- Dimensione compressa non nulla ed entro `ATTACHMENTS_MAX_BYTES`
  (predefinito 2 MiB).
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
di lavoro. Lo Step 3B non aveva ancora aggiunto un endpoint per
caricare immagini dal browser.


## Step 4A — Vista di servizio Allegati e primo caricamento

All'interno del menu Azioni di una pagina esistente viene aggiunta la voce
Allegati. La route `GET /~allegati/{*path}` è consultabile anche da chi non
ha effettuato il login. Il percorso della pagina viene normalizzato
come nelle altre route wiki; la pagina deve esistere.

La vista mostra gli allegati attivi di proprietà della pagina, con
anteprima, nome, dimensione, data del caricamento e URL pubblico. Per ora
le anteprime utilizzano direttamente il file pubblicato con caricamento
lazy e dimensionamento CSS, non si creano file miniatura sul disco.
Chi consulta la vista non riceve le chiavi fisiche dello storage né
i file cestinati. Il campo URL è selezionabile anche senza JavaScript;
il pulsante Copia URL, quando disponibile, usa gli appunti del browser
o seleziona il campo se la copia automatica non è consentita.

Il nuovo URL deve funzionare sia con il Markdown:

```markdown
![Impostazioni video](/~media/123/settings.png)
```

sia con il tag HTML che l'editor già propone, mantenendo allineamento e
dimensioni:

```html
<div align="center">
  <img src="/~media/123/settings.png" width="400">
</div>
```

Il pulsante dell'editor e il renderer non sono stati modificati;
è stato solo aggiunto un test di regressione per questa combinazione.
L'inserimento automatico del riferimento dall'editor appartiene allo Step 4B.

### Caricamento

La route `POST /~allegati/{*path}` accetta un form multipart con un token
CSRF e un singolo campo file. Il token è derivato dalla sessione e dall'ID
della pagina proprietaria, deve precedere il file nel form e viene verificato
prima di raccogliere i dati del file. Il browser invia il nome locale;
viene applicata la politica ASCII già usata dal resolver, senza modificare
silenziosamente il nome. Il Content-Type dichiarato dal client non è fidato.

- Utente autenticato su pagina modificabile; gli utenti comuni non possono
  pubblicare su pagine protette, staff/admin sì. Il servizio di pubblicazione
  controlla nuovamente i permessi in transazione.
- Limite del corpo multipart: `ATTACHMENTS_MAX_BYTES` + 64 KiB di overhead,
  solo su questa route. Il file viene letto a chunk con limite esatto dei
  byte configurati; richieste con altri campi/file o parsing incompleto
  vengono rifiutate prima di pubblicare.
- Al massimo due richieste di upload ammesse contemporaneamente alla lettura
  del form; le altre ricevono 503. Il parsing del form ha un timeout di 60 s,
  distinto dal tempo impiegato per la validazione/pubblicazione.
- La route ricontrolla la sessione dopo la lettura del form. Il servizio
  prosegue con la validazione e la pubblicazione sviluppate nello Step 3B.
- Successo: redirect 303 alla vista Allegati; ricaricare il risultato
  non reinvia il file. Errori gestiti: messaggio nella vista e status
  coerente (401/403/400/413/409/500, ecc.). Le pagine contenenti token
  e i redirect non vengono memorizzati in cache.
- Lo Step 4A passa intenzionalmente solo `ExpectedAttachment::Empty`:
  un nome attivo già esistente restituisce 409, senza sostituire né
  cestinare alcun file. Gli ID senza file attivo sono riutilizzati
  come nello Step 3B. Abiliteremo la conferma della sostituzione nello
  Step 4C, quando gli utilizzi correnti saranno tracciati in modo affidabile.

Non è ancora presente la gestione delle quote di disco complessive e della
frequenza persistente per account, né il blocco/sospensione utente. Il
prototipo resta da collaudare in locale; prima di una pubblicazione aperta
occorre decidere queste misure con l'amministratore. L'uso di anteprime
su pagine con molti allegati/immagini grandi potrà essere ottimizzato
in seguito. La vista non afferma ancora che un allegato non è utilizzato:
il tracciamento e gli avvisi sulle guide utilizzatrici verranno collegati
nello Step 4C.

### Collaudo dello Step 4A

È abilitata la feature `multipart` della dipendenza axum già presente.
Cargo.lock deve essere rigenerato da Cargo, non modificato a mano:

```bash
cargo check
git diff --stat Cargo.lock
cargo test --locked
cargo build --locked
node tests/attachment_list_ui.cjs
# Server normale fermo: test HTTP su database e storage temporanei
python3 tests/attachments_http.py
python3 tests/media_http.py
python3 tests/attachment_migrations.py
```

Non ci sono nuove migrazioni. I test HTTP creano database, sessioni e
storage temporanei, avviano e terminano il proprio server sulla porta
3000; verificano autenticazione, CSRF, pagina protetta, file non validi,
limiti, primo caricamento, URL pubblico, conflitto sul nome, redirect,
percorso Unicode e compatibilità HTML/Markdown.

Per la prova manuale, a server avviato con il DB `wiki-attachments.db` e
lo storage di lavoro, entrare in una pagina esistente non protetta,
aprire Azioni → Allegati, caricare un piccolo PNG, copiare il relativo
URL e inserirlo nel tag HTML dell'editor o in Markdown. Controllare anche
l'accesso senza login, il rifiuto di un nome duplicato e i temi chiaro/scuro
su desktop e smartphone. Non è richiesta una modifica del file .env.

### Ritocchi dello Step 4A — Revisioni e interfaccia

- Limite predefinito ridotto a 2 MiB per file. Se il valore è già
  impostato in `.env`, aggiornare `ATTACHMENTS_MAX_BYTES=2097152`
  oppure rimuoverlo per usare il default. Il limite di lettura non cambia.
- Le anteprime hanno un riquadro di massimo 250 × 150 px, senza deformare
  le immagini; il campo URL si estende per tutta la larghezza della lista.
  Su schermi stretti la lista si dispone su una colonna.
- La nuova migrazione aggiunge `page_revisions.revision_kind`: le revisioni
  precedenti sono di tipo `content`, quelle degli allegati sono di tipo
  `attachment`. Il caricamento riuscito registra autore, data e commento
  (ad esempio «Aggiunto allegato: settings.png») nella stessa transazione
  della pubblicazione, anche se il testo è invariato. Le sostituzioni
  future sono registrate con «Sostituito allegato: ...».
- Il ripristino di una revisione continua a riguardare esclusivamente il
  contenuto e i metadati della pagina: le immagini non sono versionate.
  I commenti automatici non entrano nei suggerimenti dell'editor.
- Un caricamento non invalida il blocco di modifica già acquisito:
  soltanto una nuova revisione di tipo `content` rende obsoleta la base
  dell'editor. I controlli di permesso, scadenza e token restano invariati.
- Gli allegati già caricati prima di questa migrazione non generano
  retroattivamente nuove revisioni.

Collaudo aggiuntivo: `python3 tests/attachment_revision_migrations.py`.

## Step 4B — Inserimento delle immagini nell'editor (16 dicembre 2026)

Il pulsante Immagine apre una finestra modale. Consente di:

- scegliere un allegato attivo di proprietà della pagina corrente, oppure
  caricare un nuovo file senza abbandonare il testo, i metadati o il commento;
- incollare un URL esistente, incluso quello di una guida diversa;
- inserire HTML con testo alternativo, larghezza (400 px iniziali, vuota
  per le dimensioni originali), allineamento e ombra facoltativa, oppure
  Markdown standard (senza questi attributi HTML).

Il caricamento è disponibile solo per le pagine già salvate, che hanno un
ID proprietario. La creazione di una pagina permette comunque l'inserimento
di URL già disponibili. Il caricamento è un'operazione immediata e registra
una revisione, anche se poi si chiude la finestra o si annulla l'editing:
solo il pulsante Inserisci modifica la bozza. Non si carica automaticamente
al momento del salvataggio della pagina. Un nome già attivo dà conflitto,
come nello Step 4A. La sovrascrittura resta nello Step 4C.

La vista e il caricamento usano gli stessi handler esistenti, con una
rappresentazione JSON richiesta esplicitamente tramite
`/~allegati/{path}?format=json`. Il GET restituisce nome, URL e dimensione
degli allegati attivi e, solo se autorizzati al caricamento, token CSRF
specifico della pagina; indica anche il limite configurato. Il POST
multipart verifica nuovamente tutti i permessi, il token, il limite,
il contenuto e l'assenza di un file attivo omonimo. Risponde 201 con
nome e URL pubblico in caso di successo; gli errori gestiti hanno
status HTTP e messaggio JSON. Le risposte HTML preesistenti restano
invariate (redirect 303 al successo). Non vengono esposte chiavi di storage.
Il caricamento non invalida il blocco di modifica, ma l'inserimento nel
testo richiede comunque un editor modificabile.

### Ombra facoltativa

```html
<div align="center">
  <img src="/~media/123/immagine.png" alt="Schermata" width="400" class="img-shadow">
</div>
```

La classe `img-shadow` è già ammessa dal sanitizzatore (non sono consentiti
stili inline arbitrari o gestori di eventi). L'anteprima applica inoltre
DOMPurify già prima di inserire il risultato nel DOM, oltre che dopo
la costruzione dell'indice. La regola CSS è limitata
alle immagini nella guida e nell'anteprima dell'editor; l'ombra è adattata
al tema scuro/chiaro, senza modificare il file. Non occorre rigenerare
l'HTML preesistente: le regole del renderer e il suo numero di versione
non sono cambiati. Non è richiesta alcuna migrazione del database.

### Collaudo aggiuntivo

```bash
cargo check --locked
cargo test --locked
node tests/editor_images_ui.cjs
cargo build --locked
# A server normale fermo:
python3 tests/attachments_http.py
```

Verificare manualmente l'apertura della finestra da una pagina esistente,
la scelta di un file, un nuovo caricamento senza perdere la bozza,
l'inserimento HTML con e senza ombra in entrambi i temi e la sintassi
Markdown. Controllare che la revisione del caricamento preceda quella
dell'eventuale salvataggio del contenuto. Provare anche un nome duplicato,
la chiusura senza inserimento e la creazione di una nuova pagina.

## Step 4C1 — Indice dei riferimenti correnti (16 dicembre 2026)

La pagina Allegati elenca per ogni file attivo le pagine che lo usano,
con link alla guida e indicazione «questa pagina» se anche la proprietaria
lo usa. Se il file non ha riferimenti locali, lo segnala esplicitamente.
Non è necessario che il file appartenga alla pagina che lo utilizza.

### Estrazione e aggiornamento

Il modulo `attachment_refs.rs` ispeziona l'HTML finale sanificato con
Ammonia, il parser HTML5 già incluso nel progetto, senza usare espressioni
regolari sul Markdown. Vengono raccolti `img[src]` (anche da Markdown)
e `a[href]` (link diretto al file). Codice esemplificativo, commenti,
attributi non pertinenti, testo semplice e URL di server esterni non
contano come utilizzi. Gli URL gestiti sono quelli locali portabili
generati dall'editor e dalla vista Allegati:

```markdown
![Schermata](/~media/123/immagine.png)
[Scarica](/~media/123/immagine.png)
```

```html
<img src="/~media/123/immagine.png" width="400">
```

ID e nome sono decodificati una sola volta e validati secondo le regole
del resolver. Query string e frammenti non distinguono nuove identità.
Un ID sconosciuto o un nome valido ma inesatto resta tracciato, così
la destinazione mancante può essere rilevata. Gli URL assoluti (anche
quelli assoluti verso lo stesso host) e quelli relativi alla directory
della guida non sono considerati riferimenti gestiti: usare l'URL
`/~media/...` copiato dal wiki, che resta invariato anche al cambio di
dominio o di percorso della guida.

Il set è deduplicato per (pagina utilizzatrice, ID, nome). Creazione,
salvataggio con modifiche e ripristino aggiornano contenuto, cache,
riferimenti e revisione nella medesima transazione SQLite. Le revisioni
storiche non alimentano l'indice; non è il numero di occorrenze nel testo
ma il numero di pagine correnti. I caricamenti senza modifiche al
contenuto non cambiano l'indice. I normali salvataggi senza modifiche
continuano a non creare una revisione.

### Passaggio alla versione 2 del renderer/cache

Nessuna nuova migrazione o dipendenza Cargo. La tabella
`attachment_references` esiste già dallo Step 2. `render_version` ora
certifica il bundle derivato HTML, TOC e riferimenti. La versione 2
rende obsolete le precedenti cache in versione 1, anche quando il loro
HTML non è cambiato. Prima di collaudare la vista, a server fermo e
dopo il backup del database:

```bash
cargo run --release --locked -- --rebuild-render-cache
```

Ogni pagina è rigenerata e il suo insieme di riferimenti sostituito
nella stessa transazione; in caso di errore nessuno dei due cambiamenti
parziali viene pubblicato. Il comando non scrive revisioni, timestamp
editoriali o file fisici. È ripetibile e `--force` può riparare anche
un indice in versione 2 modificato fuori dall'applicazione.

Finché esistono pagine con cache assente/obsoleta, l'elenco dichiara
esplicitamente che l'indice è parziale e mostra soltanto gli utilizzi
delle pagine già aggiornate. Il JSON restituisce
`reference_index_complete` e, per ogni file, `used_by`. Queste informazioni
saranno necessarie per le future conferme di sovrascrittura/cestinazione:
prima di operazioni distruttive occorrerà verificare che l'indice sia
completo e ricontrollare gli utilizzi nella transazione di pubblicazione.

### Collaudo

```bash
cargo check --locked
cargo test --locked
cargo run --release --locked -- --rebuild-render-cache
sqlite3 wiki-attachments.db "SELECT render_version,count(*) FROM pages GROUP BY render_version;"
sqlite3 wiki-attachments.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
cargo build --locked
python3 tests/attachments_http.py
python3 tests/render_cache_cli.py wiki-attachments.db
```

I test HTTP e CLI vanno eseguiti con il server normale fermo. Il test CLI
usa una copia temporanea, non modifica il database indicato. Provare
manualmente un allegato usato nella pagina proprietaria e in un'altra
guida, quindi togliere il riferimento in una delle due e controllare la
lista. La sostituzione di un file omonimo è ancora disabilitata fino allo
Step 4C2.

## Step 4C2 — Sostituzione conservativa con conferma (16 dicembre 2026)

Caricare un'immagine con il nome esatto di un allegato già attivo non
pubblica immediatamente il nuovo file. La pagina Allegati e la finestra
immagini dell'editor mostrano il nome in conflitto e tutte le pagine
correnti che utilizzano il suo URL (compresa la proprietaria, se lo usa).
Si può annullare oppure premere esplicitamente «Sostituisci». Con
JavaScript il file locale rimane selezionato. Senza JavaScript il
form HTML di conferma richiede di selezionare di nuovo il file omonimo.

La conferma riguarda la versione attiva e la lista esatta delle pagine
interessate, è legata alla sessione e all'identità della pagina
proprietaria, e non espone chiavi fisiche. Il POST multipart accetta
`csrf`, un eventuale campo `confirmation` e poi `file`. Se manca la
conferma o nel frattempo cambia la versione attiva o la lista degli
utilizzi, il server restituisce 409 e una nuova richiesta di conferma
(se l'allegato è ancora attivo). Non avvengono sostituzioni automatiche.
L'indice deve essere completo: se necessario rigenerare la cache.

La pubblicazione verifica nuovamente permessi, completezza e
conferma nella transazione SQLite di scrittura, dopo aver validato e
preparato il nuovo file. Conserva ID, URL e riferimenti, sposta i
metadati del vecchio blob in `attachment_trash` e registra una revisione
di tipo attachment («Sostituito allegato: nome»). Il vecchio blob non
viene modificato. La nuova immagine è visibile allo stesso URL senza
modificare il Markdown; anche le guide che la condividono la vedono.
Non viene creata una nuova revisione sulle altre guide. Non viene
alterata la bozza aperta nell'editor. Il cestino è già alimentato ma la
relativa interfaccia di gestione/ripristino arriverà in uno step successivo.
Nessuna nuova migrazione, dipendenza o versione del renderer.

### Collaudo

```bash
cargo check --locked
cargo test --locked
node tests/editor_images_ui.cjs
node tests/attachment_list_ui.cjs
cargo build --locked
# A server normale fermo:
python3 tests/attachments_http.py
```

Provare un nome duplicato prima annullando, poi confermando dalla pagina
Allegati e dall'editor. Verificare che l'immagine condivisa cambi in
entrambe le guide, che il suo URL non cambi e che la revisione compaia
nello storico della proprietaria e nelle modifiche recenti. I test
automatici usano database e archivi temporanei isolati.

## Step 4D — Cestino e ripristino reversibile (16 dicembre 2026)

La pagina Allegati contiene una sezione espandibile «Cestino (N)», visibile
solo agli utenti che possono modificare la pagina proprietaria, con
anteprime, nome, dimensione e date originali di caricamento/cestinazione.
Le immagini attive possono essere cestinate; quelle cestinate possono essere
ripristinate. La conferma è una normale pagina HTML e non richiede JavaScript.

- **Cestina:** disattiva l'immagine all'URL pubblico, lasciando intatti
  identità, riferimenti, Markdown e blob fisico. Registra «Cestinato allegato:
  nome». Le guide che la usano avranno un'immagine mancante finché non viene
  ripristinata o ricaricata.
- **Ripristina:** ripubblica esattamente il blob selezionato al suo URL
  originale, conservandone i metadati di caricamento. Se c'è già un file
  attivo omonimo, lo sposta nel cestino, senza perdita di dati. Registra
  «Ripristinato allegato: nome». Non cambia i riferimenti e non crea una
  revisione sulle altre guide.
- I tasti sono riservati ad utenti autenticati autorizzati a modificare la
  pagina proprietaria. Anche le anteprime del cestino verificano questi
  permessi e non sono disponibili anonimamente, né attraverso l'URL pubblico.
  La route privata usa l'ID del record cestinato, non la chiave fisica.
  Quando il record viene ripristinato, quell'URL privato non è più valido.
- Non si può eseguire l'operazione senza un indice completo dei riferimenti.
  La conferma mostra le guide interessate anche se il file non è attivo.

### Route e consistenza

`GET /~gestione-allegati/{path}?action=trash&id=ID` mostra la conferma
per un allegato attivo; `action=restore&id=ID` per un record nel cestino.
Il POST urlencoded deve contenere `action`, `id`, `csrf` e `confirmation`.
Permessi e CSRF sono verificati prima di ogni scrittura. Il token è legato
alla sessione, all'azione, al proprietario, all'ID del record selezionato,
alle chiavi fisiche coinvolte e alla lista esatta delle guide correnti.
Se la situazione cambia, viene richiesta una nuova conferma (409), oppure
viene mostrata la lista se l'oggetto non è più disponibile.

`GET /~media-cestino/{id}` serve solo il file cestinato selezionato a chi
ha permesso di modifica del proprietario, con gli stessi controlli MIME,
dimensione e signature della route media e con no-store/nosniff. L'editor
continua a ricevere soltanto le immagini attive.

Il servizio `attachment_trash.rs` controlla la leggibilità del blob
da ripristinare prima di aprire la transazione di scrittura. I file
erano già validati al caricamento e non vengono mai modificati dalle
operazioni correnti. Un file fisico mancante o non leggibile impedisce
il ripristino. La transazione `BEGIN IMMEDIATE` ricontrolla permessi,
indice, conferma e stato del file; libera le chiavi attive e cestinate
nell'ordine richiesto dai trigger SQL, aggiunge la revisione e committa
tutto insieme. Non vengono cancellati o rinominati file fisici.
La cancellazione definitiva (riservata a staff/admin) e l'audit degli
orfani restano esplicitamente fuori da questo step: dovranno garantire
che anche un ripristino concorrente non possa perdere un blob.

Nessuna nuova migrazione, dipendenza Cargo o versione renderer.

### Collaudo

```bash
cargo check --locked
cargo test --locked
cargo build --locked
# A server normale fermo:
python3 tests/attachments_http.py
```

Provare un'immagine condivisa: aprire «Cestina», verificare i riferimenti,
annullare, poi confermare. Verificare che entrambe le guide mantengano
il riferimento ma che l'immagine non si veda più. Dal Cestino della
pagina recuperare il file; quindi ripetere il recupero di un vecchio file
mentre un altro omonimo è attivo. Controllare le revisioni della proprietaria,
ModificheRecenti e i permessi di una pagina protetta. Cestina e Ripristina
sono reversibili; nessun pulsante di eliminazione definitiva è presente.

## Step 4E — Eliminazione definitiva dal cestino (16 dicembre 2026)

Accanto a «Ripristina», **solo staff e amministratori** vedono il tasto
«Elimina definitivamente». L'azione riguarda una singola copia già
cestinata, non l'identità pubblica, l'eventuale immagine attiva o le altre
copie. La pagina di conferma indica esplicitamente l'irreversibilità,
le guide che usano l'URL pubblico e se esiste un'immagine attiva.
L'identità dell'allegato resta riservata: anche dopo avere eliminato
l'ultima copia, ricaricare un file omonimo riutilizza lo stesso URL.
Nessuno svuotamento automatico o collettivo.

Il GET `/~gestione-allegati/{path}?action=purge&id=ID` mostra la conferma
relativa all'ID del record cestinato. Il POST usa gli stessi campi
urlencoded degli altri interventi, compreso il token legato ad azione,
sessione, stato del cestino, file attivo e riferimenti. La completezza
dell'indice, l'identità del proprietario, i permessi staff/admin e il
token vengono ricontrollati nel servizio dentro una transazione
`BEGIN IMMEDIATE`. Un GET non modifica nulla. Non si può eliminare
direttamente una copia attiva.

### Cancellazione fisica e sicurezza in caso di interruzione

Nuova migrazione `20261216190000_add_attachment_purge_pending.sql`:
aggiunge il flag `attachment_trash.purge_pending` (0/1). Tutti i
record esistenti conservano la piena recuperabilità (default 0).
Un trigger impedisce di annullare un marker già confermato o di
modificarne l'identità/chiave.

La cancellazione è divisa in due transazioni per evitare di lasciare
un record apparentemente recuperabile che punti a un file ormai
inesistente.

1. Il primo commit imposta `purge_pending=1` e registra la revisione
   «Eliminazione definitiva allegato: nome». Da questo momento il
   record non può essere ripristinato né visualizzato attraverso
   `/~media-cestino/{id}`; la chiave fisica resta riservata, anche
   in caso di interruzione. Il server imposta SQLite `synchronous=EXTRA`
   per ogni connessione (in WAL è sufficiente FULL); il servizio
   rifiuta l'eliminazione con journal o sincronizzazione non durevoli.
   Se il commit non è confermato, non parte alcuna cancellazione fisica.
2. Una seconda transazione di scrittura ricontrolla permessi e record
   riservato. Tenendo il guard di scrittura, un worker elimina soltanto
   il file regolare con quella chiave (assenza già confermata = successo)
   e sincronizza la directory su Unix. Solo dopo elimina la riga
   pending e committa. Il task di completamento non è annullato
   dall'abbandono della richiesta HTTP. La revisione è registrata
   una sola volta, nel momento dell'approvazione irreversibile.

In caso di errore o crash dopo il primo commit, staff/admin vedono
«Eliminazione in sospeso» e possono selezionare «Completa eliminazione».
Anche se il file era già stato rimosso fisicamente, il completamento è
sicuro e non crea una seconda revisione. Un utente comune non vede il
record pending e non può tentare il ripristino neppure usando un
vecchio token. L'immagine attiva e i riferimenti non vengono modificati.

La cancellazione riguarda lo storage corrente, non eventuali copie
di backup. L'audit degli orfani creati da interruzioni durante i
caricamenti resta una futura operazione offline separata: nessun comando
o route cancella automaticamente chiavi non conosciute dal database.

### Collaudo

A server fermo, fare un backup **coerente sia del database sia della
directory ATTACHMENTS_DIR**, quindi applicare la nuova migrazione:

```bash
cargo check --locked
cargo test --locked
python3 tests/attachment_purge_migrations.py
sqlx migrate run
sqlite3 wiki-attachments.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
cargo build --locked
python3 tests/attachments_http.py
```

Per il test manuale usare esclusivamente immagini sacrificabili o una
copia separata del database e dello storage. Verificare che un utente
comune non possa eliminare definitivamente, che staff/admin vedano
l'avviso, che annullare non produca effetti e che confermare cancelli
solo la copia selezionata. Il test HTTP usa una directory temporanea
isolata, compreso il caso di cancellazione fisica fallita e successivo
completamento di un file già assente. Nessuna nuova dipendenza Cargo e
nessuna rigenerazione della cache.
