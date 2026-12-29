# Amministrazione (step 1)

Le pagine di servizio GET `/~admin` e `/~admin/utenti` sono riservate agli
amministratori. Il menu nell'header usa il ruolo corrente, ma ogni handler
verifica autonomamente sessione e ruolo lato server. Chi non ha una sessione
valida viene indirizzato al login, gli utenti standard e staff ricevono HTTP
403. Le risposte amministrative usano Cache-Control: no-store. Nessuna azione
di modifica di ruolo, scheda individuale o registro è introdotta nello step 1.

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
cargo build --locked
python3 tests/admin_panel_http.py
```

Gli script SQL/HTTP usano DB di prova; lo script HTTP avvia un proprio server
sulla porta 3000 e uno storage temporaneo. Per il test manuale, avviare il
server normale e controllare Amministrazione con un admin, poi con staff,
utente ordinario e visitatore, anche aprendo direttamente gli URL.

I nickname non sono ancora link a schede individuali: queste arriveranno
nello step 2. Cambio ruolo e registro amministrativo sono previsti nello
step 3.
