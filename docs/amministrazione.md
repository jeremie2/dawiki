# Amministrazione (step 1 e 2)

Le pagine di servizio GET `/~admin`, `/~admin/utenti` e
`/~admin/utenti/{id}` sono riservate agli
amministratori. Il menu nell'header usa il ruolo corrente, ma ogni handler
verifica autonomamente sessione e ruolo lato server. Chi non ha una sessione
valida viene indirizzato al login, gli utenti standard e staff ricevono HTTP
403. Le risposte amministrative usano Cache-Control: no-store. Nessuna azione
di modifica di ruolo o registro è introdotta nei primi due step.

## Elenco utenti

- Ricerca per sottostringa letterale del nickname (ASCII, senza distinzione di
  maiuscole/minuscole), filtro per ruolo, ordinamento tramite intestazioni
  cliccabili (ascendente/discendente), 50 utenti per pagina.
- L'elenco iniziale è ordinato per nickname. Le date mancanti rimangono in
  fondo in entrambi i versi. Nickname e ID risolvono eventuali parità.
- Conteggio e risultati sono letti nello stesso snapshot SQLite; i parametri
  sono associati, compresi chiave e verso di ordinamento (validati prima
  dell'esecuzione). Le due query sono statiche, compatibili con SqlSafeStr
  di SQLx 0.9.
- Nessun indirizzo email, hash password, token o dato di sessione nell'elenco.
- Contributi: conteggio di tutte le revisioni attribuite all'utente ancora
  presenti nel DB (content, attachment, trash, restore, rename); l'ultimo
  contributo è la data massima di tali revisioni. Non è un conteggio a vita:
  cancellando una pagina definitivamente spariscono anche le sue revisioni.
- I timestamp SQLite sono UTC, formattati dal JS delle date già esistente.

## Scheda individuale (step 2)

- Il nickname nell'elenco apre `/~admin/utenti/{id}` tramite l'ID utente.
- La scheda è di sola lettura: nickname, ID, email, ruolo, iscrizione,
  ultimo login, ultimo contributo e totale delle revisioni. L'email non
  compare nella lista generale. Nessun hash password o token di sessione.
- Attività più recenti per prime, 50 per pagina; a parità di timestamp
  ordine decrescente di ID revisione. Conteggio e lista nello stesso snapshot.
- Le tipologie editoriali, allegati, cestinazione, ripristino dal cestino e
  rinomina sono distinte. I ripristini editoriali sono revisioni content,
  quindi non sono distinguibili da altre modifiche se non dal commento.
- I collegamenti usano il percorso attuale e codificato della pagina.
  Il diff confronta con la precedente revisione esistente della stessa pagina,
  indipendentemente da chi l'ha scritta. La prima revisione non ha diff.
- Le revisioni prive di autore e quelle di pagine eliminate definitivamente
  non contribuiscono all'attività individuale. Nessuna nuova migrazione.

## Migrazione

`20261229110000_add_user_activity.sql` aggiunge `users.last_login_at` (NULL
per gli account preesistenti, senza retrodatazioni) e un indice sulle revisioni
per autore, data e ID. Registrazione, consultazione e logout non aggiornano tale
data. Il login riuscito aggiorna il valore nella medesima transazione che
crea la sessione. Non sono previste nuove dipendenze o rigenerazioni del renderer.

## Collaudo

A server fermo, con backup e DB/storage di sviluppo separati:

```sh
sqlx migrate run
cargo check --locked
cargo test --locked
cargo clippy --locked --all-targets
python3 tests/admin_activity_sql.py
python3 tests/admin_user_detail_sql.py
cargo build --locked
python3 tests/admin_panel_http.py
python3 tests/admin_user_detail_http.py
```

Gli script SQL/HTTP usano DB di prova; lo script HTTP avvia un proprio server
sulla porta 3000 e uno storage temporaneo. Per il test manuale, avviare il
server normale e controllare Amministrazione con un admin, poi con staff,
utente ordinario e visitatore, anche aprendo direttamente gli URL.

Cambio ruolo e registro amministrativo sono previsti nello step 3.
