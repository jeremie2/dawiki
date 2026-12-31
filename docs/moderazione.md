# Moderazione e modalità antispam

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

Fuori da questo branch: gestione della protezione delle singole pagine
dal menu «Altre azioni»; attualmente si imposta `pages.is_protected` via SQL.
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
