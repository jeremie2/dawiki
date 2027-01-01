# Modalità manutenzione

La manutenzione è indipendente dai quattro livelli antispam. In particolare,
il livello 3 di emergenza consente ancora la lettura pubblica; la manutenzione
riserva invece l'intero wiki agli amministratori.

## Comportamento

- Modalità inizialmente disattivata: nessun cambiamento alle impostazioni
  antispam o ai permessi ordinari.
- Durante la manutenzione tutte le richieste pubbliche (incluse immagini,
  risorse statiche, API, registrazione, pagine inesistenti e POST) sono
  intercettate dal filtro del router e ricevono la pagina di servizio HTTP 503,
  con `Cache-Control: no-store`.
- Eccezione: `GET /~login` mostra il modulo minimale di accesso per gli
  amministratori, nella stessa pagina 503 senza navigazione del wiki.
  Il relativo POST può creare una sessione solo per un admin, se le credenziali
  sono valide e la policy corrente lo consente. Un fallimento durante la
  manutenzione mostra un errore generico nel modulo, senza dettagli sull'account.
- Gli admin con sessione valida continuano a usare tutte le funzioni del wiki,
  comprese le risorse statiche; le registrazioni restano chiuse anche per loro.
  Le risposte admin durante la manutenzione sono marcate `no-store`.
- Le sessioni non admin rimangono nel database, ma risultano temporaneamente
  inutilizzabili. Tornano utilizzabili alla riapertura, se non sono nel
  frattempo scadute/revocate e l'account non è sanzionato.
- I lock degli editor non admin vengono liberati nella stessa transazione
  dell'attivazione. Alla riapertura non vengono ricreati: l'editor deve
  riacquisire il lock. I lock admin restano validi secondo le normali regole.
- Il filtro decide se ammettere una richiesta all'ingresso del router.
  Una lettura già ammessa prima dell'attivazione può concludersi; non è
  possibile ritirare risorse già inviate al browser. Le scritture editoriali,
  invece, ricontrollano la sessione e la policy sotto il guard SQLite di
  scrittura già esistente. Quelle che acquisiscono il guard dopo
  l'attivazione non possono proseguire se non autorizzate.

## Step 1 — Motore

La migrazione `20270101220000_add_maintenance_mode.sql` aggiunge a `wiki_moderation_settings` tre colonne:
`maintenance_enabled`, `maintenance_message` (testo semplice, massimo
2000 caratteri SQLite), `maintenance_version` (distinta dalla versione
antispam, usata dai moduli amministrativi dello Step 2).
La migrazione non riscrive quelle precedenti. Ricrea le viste
`site_moderation_policy` e `user_moderation_policy` con l'overlay della
manutenzione: chiusura registrazione e negazione di login/contribuzione ai
non admin. Il trigger SQL elimina i lock esclusi all'attivazione; il rollback
dell'UPDATE ripristina anche i lock. Non vengono cancellate sessioni né
create revisioni editoriali.

`src/routes/maintenance.rs` controlla stato e sessione admin esatta in
un'unica query. L'assenza del record di configurazione o un errore di accesso
al database non aprono il wiki. Se la manutenzione è disattivata la query
non esamina la sessione admin. I controlli delle scritture già distribuiti
nel backend (incluse pubblicazione/cestino allegati, categorie, revisioni,
rinomina e redirect) riutilizzano automaticamente le nuove viste.
Login, registrazione e logout verificano anch'essi la policy corrente nei
rispettivi percorsi di scrittura. Il template HTML di servizio è autonomo,
senza dipendenze da CSS/JS del wiki, e il messaggio viene escapato da Tera.

## Step 2 — Interfaccia e registro

Dal pannello **Amministrazione → Modalità manutenzione** (/~admin/manutenzione)
un admin può selezionare lo stato operativo o la manutenzione e modificare
il messaggio pubblico, anche a wiki aperto. Il salvataggio modifica stato e
messaggio insieme; una motivazione facoltativa è riservata al registro.
Il messaggio è obbligatorio (da 1 a 2000 unità UTF-16), in testo semplice,
con supporto per più righe; CRLF e CR sono normalizzati a LF, il testo viene
escapato sia nella schermata pubblica sia nel modulo e nel registro.
La pagina di servizio è autonoma, responsive, con tema chiaro/scuro e link
al modulo admin. Non carica risorse esterne, che sarebbero bloccate dal filtro.

Il pannello mostra lo stato attuale; durante la manutenzione il banner
delle pagine normale è sostituito dall'avviso con link alla gestione.
Il pannello antispam rimane utilizzabile dagli admin: eventuali modifiche
esplicite alle impostazioni antispam vengono applicate alla riapertura,
senza che l'attivazione o disattivazione le alterino automaticamente.

Il POST è riservato agli admin anche lato server, con token CSRF derivato
dalla sessione esatta e dalla versione attesa. Sotto `BEGIN IMMEDIATE`
vengono verificati sessione, ruolo e versione; un modulo obsoleto riceve
409 anche dopo un cambio A → B → A. La versione manutenzione è
indipendente da quella antispam. Nessun aggiornamento o audit per un
salvataggio senza cambiamenti effettivi.

La migrazione `20270101230000_create_admin_maintenance_log.sql` aggiunge
la tabella `admin_maintenance_changes`, senza modificare lo stato iniziale
o le migrazioni precedenti. L'UPDATE delle impostazioni, il trigger di
rilascio dei lock dello Step 1 e l'INSERT dell'audit sono nella stessa
transazione: un errore annulla tutto. Il registro amministrativo esistente
include attivazioni, disattivazioni e modifiche del messaggio; mostra
l'amministratore, la data, la motivazione e, quando cambia, il testo
precedente e successivo in una sezione espandibile. Nessuna revisione
editoriale viene generata per queste azioni.

Usare l'interfaccia, non SQL diretto, per cambiare le impostazioni del wiki.
Il test del motore dello Step 1 continua a usare SQL esclusivamente nel
database temporaneo; il nuovo test dello Step 2 usa le route HTTP reali.

## Collaudo

A server normale fermo e con il database di sviluppo corretto in `.env`:

```bash
sqlx migrate run
cargo check --locked
cargo test --locked
cargo clippy --locked --all-targets
cargo build --locked
python3 tests/maintenance_policy_sql.py
python3 tests/admin_maintenance_sql.py
python3 tests/maintenance_http.py
python3 tests/admin_maintenance_http.py
sqlite3 -ifexists wiki-maintenance.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

Il test SQL verifica upgrade e DB nuovo, tutte le combinazioni dei livelli,
preferenze di registrazione e manutenzione, sessioni esatte, vincoli,
rilascio e rollback dei lock e due connessioni concorrenti.
Il test HTTP avvia autonomamente il server sulla porta 3000 con database e
storage temporanei, verifica la schermata per tutti i ruoli, tentativi di
login e registrazione, vecchi moduli, media, accesso admin da browser nuovo,
contributi admin e ripristino delle condizioni precedenti.
I due test dello Step 2 verificano anche l'upgrade con audit, l'accesso admin
esclusivo, i token CSRF, la versione indipendente, il no-op, il rollback in
caso di errore del registro, la modifica del solo messaggio, la riapertura
e il registro unificato.

Per il collaudo manuale avviare il server normale, autenticarsi come admin
e aprire Amministrazione → Modalità manutenzione. Modificare il messaggio,
attivare la modalità e aprire il wiki in una finestra privata (o con una
sessione non admin già aperta). Verificare che siano sempre visibili solo
la schermata 503 e il collegamento al login admin. Tornare nella finestra
admin, controllare il banner e il registro, modificare il messaggio e
disattivare la manutenzione. Verificare la riapertura e il ripristino
delle sessioni e dei permessi antispam.

Dopo il collaudo, sul database di sviluppo `maintenance_enabled` deve essere
0 se il sito è stato riaperto (i test automatici non usano quel database).
È possibile verificarlo in sola lettura:

```bash
sqlite3 -ifexists wiki-maintenance.db "SELECT maintenance_enabled,maintenance_version FROM wiki_moderation_settings;"
```
