# Moderazione e modalità antispam

**Stato attuale: Step 2 — moderazione individuale.** Vedi la sezione finale per i controlli attivi.

## Step 1 — Fondamenta (31 dicembre 2026)

La moderazione agisce sugli account interni del wiki, indipendentemente
dal sistema di autenticazione (per ora locale, in futuro eventualmente
Ubuntu One).

**In questo step le regole sono calcolabili ma non ancora applicate dalle
route HTTP.** Non attivare manualmente sanzioni o modalità di emergenza
credendo che il wiki sia protetto: i controlli, le revoche delle sessioni,
la liberazione dei blocchi dell'editor e l'interfaccia arriveranno negli
step successivi. Non viene modificato alcun template o CSS.

### Modello dati

La migrazione `20261231120000_add_moderation_policy.sql` è additiva:

- `users.is_trusted`: 0 o 1, con valore iniziale 0 anche per gli utenti
  preesistenti. È indipendente dal ruolo.
- `users.moderation_state`: `active`, `suspended` o `blocked`, inizialmente
  `active`.
- `users.suspended_until`: timestamp UTC nel formato SQLite
  `YYYY-MM-DD HH:MM:SS`, obbligatorio per una sospensione e NULL per gli
  altri stati. Stato e data vanno modificati nella stessa istruzione.
- `wiki_moderation_settings`: una sola riga prevista (ID 1), livello
  antispam da 0 a 3 e preferenza autonoma di apertura delle registrazioni.
  Valori iniziali: livello 0 e registrazioni aperte.

L'admin non è sanzionabile: il vincolo SQLite garantisce anche che non si
possa promuovere ad admin direttamente un account ancora contrassegnato
come sospeso o bloccato. Va prima riportato allo stato active.

La vista `site_moderation_policy` calcola l'effettiva possibilità di
registrazione, che richiede sia la preferenza attiva sia il livello 0.
La vista `user_moderation_policy` espone stato registrato, stato effettivo,
fiducia, ruolo e due permessi distinti:

- `can_login`: falso durante una sospensione non scaduta o un blocco.
- `can_contribute`: richiede un account effettivamente attivo e
  l'appartenenza a una classe ammessa dall'emergenza.

Una sospensione scaduta (data minore o uguale all'ora UTC corrente)
equivale a un account attivo, senza modificare il dato registrato. Non è
necessario un job, né una scrittura durante la consultazione.

| Livello | Ordinari | Fidati | Staff | Admin | Registrazioni pubbliche |
|---|---|---|---|---|---|
| 0 — Ordinario | sì | sì | sì | sì | secondo preferenza |
| 1 — Fidati | no | sì | sì | sì | chiuse |
| 2 — Staff | no | no | sì | sì | chiuse |
| 3 — Admin | no | no | no | sì | chiuse |

La tabella si riferisce ai contributi degli account attivi: login e
consultazione rimangono disponibili durante l'emergenza. La fiducia non
conferisce privilegi staff: restano in vigore ruoli, protezione delle
pagine, controlli delle sessioni, CSRF, lock e specifici permessi di
ogni operazione.

### Modulo Rust

`src/moderation.rs` legge le viste tramite `site_policy`,
`account_policy` e `live_session_policy`. L'ultima funzione controlla
l'esatta sessione (ID utente, hash derivato dal token presentato e scadenza)
e la possibilità di login; il chiamante deve anche verificare il permesso
di contribuire e quello specifico dell'operazione.

L'assenza della riga delle impostazioni non equivale a modalità ordinaria:
la lettura del sito fallisce e le viste non forniscono autorizzazioni.
Le funzioni ricevono una connessione SQLite e possono essere utilizzate
entro un `BEGIN IMMEDIATE` insieme alla mutazione. Le route non le
chiamano ancora, pertanto non si tratta ancora di una protezione attiva.

### Interventi successivi

1. Sanzioni individuali, controllo del login/sessioni, revoca delle
   sessioni e dei lock, registro dei provvedimenti, aggiornamenti atomici.
2. Utenti fidati, filtri e gestione multipla.
3. Applicazione della regola generale a tutte le operazioni mutative,
   anche sotto il guard di scrittura (inclusi allegati/archivio, editor,
   ripristini, categorie, redirect e operazioni staff). Liberazione dei
   lock degli utenti esclusi quando cambia la modalità.
4. Interfaccia per i livelli di emergenza, controllo delle registrazioni
   e avviso personalizzabile; nessuna attivazione prima dei controlli
   server completi. Registrazioni su richiesta da definire con la scelta
   del provider.
5. Collaudo complessivo. Il registro esistente dei cambi di ruolo resta
   invariato in questo step.

Fuori da questo branch: prima modalità manutenzione, poi gestione della
protezione delle singole pagine dal menu «Altre azioni»; attualmente si imposta `pages.is_protected` via SQL.
Anche questa futura azione dovrà rispettare la politica di moderazione.

### Collaudo

A server fermo, nel DB di sviluppo separato:

```sh
sqlx migrate run
cargo check --locked
cargo test --locked
cargo clippy --locked --all-targets
python3 tests/moderation_policy_sql.py
```

Il test Python usa DB SQLite isolati, le migrazioni reali e le stesse
query del modulo Rust. Copre migrazione additiva, stato iniziale, vincoli
(inclusi admin e date), matrice dei permessi, scadenze, sessione esatta e
assenza della riga delle impostazioni.

A livello HTTP il comportamento deve rimanere quello precedente allo
step 1. Non è necessaria alcuna modifica al file .env o rigenerazione
della cache di rendering.

## Step 2 — Moderazione individuale

Completata l'integrazione delle sanzioni individuali nelle route e nella
scheda utente del pannello amministrativo. Il testo dello step 1 sopra
descrive la baseline precedente, non il comportamento attuale.

### Amministrazione

- La scheda `/~admin/utenti/{id}` mostra lo stato effettivo dell'account.
  Solo un admin può inviare il modulo POST
  `/~admin/utenti/{id}/moderazione` (destinatario user o staff, mai admin).
- Sospensione: immettere un numero intero di giorni da 1 a 365 (default 1).
  La scadenza UTC è calcolata dall'orologio SQLite al momento del
  provvedimento (un giorno equivale a 24 ore); reimpostare la sospensione significa calcolare la nuova
  scadenza da quel momento, non sommare tempo alla vecchia. Il blocco
  non ha scadenza. Entrambi sono revocabili.
- Motivazione facoltativa, una sola riga, max 250 unità UTF-16. Un
  provvedimento già applicato e identico, la revoca di un account
  effettivamente attivo o un modulo obsoleto ricevono 409.
- La nuova migrazione `20261231150000_create_admin_moderation_log.sql`
  aggiunge `users.moderation_version` (inizialmente 0) e la tabella
  `admin_moderation_changes`. Il token CSRF è vincolato a sessione,
  ID destinatario e versione visualizzata. La versione aumenta a ogni
  intervento effettivo, impedendo anche la ripresentazione di un vecchio
  modulo dopo un ciclo attivo → bloccato → attivo.
- In una singola transazione `BEGIN IMMEDIATE` si ricontrollano la
  sessione/il ruolo admin, il target e la versione, si aggiorna lo stato,
  si registra il provvedimento e, per sospensione/blocco, si revocano
  tutte le sessioni e i lock editoriali del destinatario. In caso di
  errore non deve rimanere alcuna modifica parziale. Nessuna revisione
  editoriale viene aggiunta o rimossa.
- Il registro `/~admin/registro` unisce i cambi di ruolo precedenti e
  i provvedimenti di moderazione, con paginazione unica. I due log
  persistenti sono distinti; l'ordinamento per data, tipo e ID è
  deterministico (non si presume un ordine temporale inferiore al
  secondo tra eventi di tipi differenti). Le scadenze automatiche non
  creano eventi admin. Modifiche SQL manuali non sono interventi web
  registrati.

### Login e sessioni

`current_user()` consulta la vista `user_moderation_policy` e non accetta
sessioni di account sanzionati. Dopo avere verificato le credenziali,
`login()` ricontrolla lo stato sotto il guard di scrittura prima di creare
la sessione e aggiornare `last_login_at`: risposta 403 in caso di sanzione.
Non divulga lo stato a chi non conosce la password.

La scadenza o la revoca consentono un **nuovo login**, mai il recupero
delle sessioni revocate dall'intervento. La lettura anonima delle pagine
pubbliche rimane disponibile. Non si alterano ruoli, fiducia o storico dei
contributi.

### Guardie di scrittura

Il controllo centrale `SessionActor` / `contribution_session` verifica
la sessione esatta (hash del cookie, ID utente, scadenza) e
`can_contribute` all'interno di `BEGIN IMMEDIATE`, insieme alle ACL e
ai vincoli dell'operazione già esistenti. Si applica a:

- creazione, salvataggio, ripristino di revisione;
- acquisizione e rinnovo del lock (il rilascio del proprio lock è
  consentito anche in sola lettura, ma richiede la sessione ancora valida);
- rinomina, cestinazione, ripristino e cancellazione definitiva delle pagine;
- creazione/eliminazione dei redirect e gestione delle categorie;
- pubblicazione/rimpiazzo, cestinazione, ripristino e purge degli allegati,
  compreso l'archivio scollegati.

I servizi di allegati ricevono l'identità della sessione anziché il solo
ID. Ricontrollo prima della pubblicazione e sotto il guard dopo la
validazione/lettura del file; mantenute le precauzioni originali per
rollback incerto, blob non pubblicati e purge pending. Una sessione
revocata non può essere sostituita implicitamente da un nuovo login dello
stesso utente. Se il primo commit di un purge è già avvenuto ma la
sessione non è più valida nella seconda transazione, il marker pending
rimane disponibile per un successivo completamento autorizzato.

Una mutazione già serializzata e committata prima della sanzione resta
valida; nessuna mutazione che entra nel guard dopo la sanzione può
utilizzare la sessione revocata. Le sessioni in attesa di scrittura sono
ricontrollate. La cancellazione di un lock non elimina il testo che
l'utente ha ancora nel browser.

**Non attivare ancora l'emergenza tramite SQL:** il criterio di contribuzione
è ora integrato nelle mutazioni esistenti, ma i menu, gli avvisi, il
controllo delle registrazioni e la liberazione dei lock al cambio di livello
non sono ancora stati implementati. La registrazione locale resta
invariata. Nessuna nuova dipendenza, modifica al renderer, CSS o JS.

### Collaudo

A server fermo e con DB/storage di sviluppo separati:

```sh
sqlx migrate run
cargo check --locked
cargo test --locked
cargo clippy --locked --all-targets
python3 tests/admin_moderation_sql.py
python3 tests/moderation_policy_sql.py
python3 tests/admin_roles_sql.py
cargo build --locked
python3 tests/admin_moderation_http.py
python3 tests/admin_roles_http.py
python3 tests/attachments_http.py
python3 tests/attachment_archive_http.py
```

I test HTTP avviano un server sulla porta 3000 con database e storage
temporanei; non modificano il wiki di sviluppo. Per la verifica manuale:
aprire una scheda utente da admin, mantenere una sessione ordinaria/staff
in un altro profilo browser, iniziare una modifica, sospendere o bloccare
l'account, verificare che una vecchia scheda non salvi, che il lock sia
liberato, che il login sia negato e che il registro mostri l'intervento.
Revocare e accedere nuovamente. Le vecchie sessioni devono restare invalide.
