# Ciclo di vita delle pagine — Step 2: rinomina e redirect

## Rinomina

Staff e admin: Azioni → Rinomina pagina. Il nuovo percorso è normalizzato
come in creazione; il form propone, ma permette di deselezionare, la creazione
di un redirect dal vecchio indirizzo. Anche una pagina cestinata può essere
rinominata da staff/admin. Le eventuali sottopagine sono elencate, ma **nessuna**
viene spostata automaticamente. Non serve che esista la pagina superiore.

Il titolo automatico (uguale all'ultimo segmento del percorso precedente)
assume il nuovo ultimo segmento; il titolo personalizzato rimane invariato.
I vecchi snapshot storici non cambiano: un ripristino editoriale conserva
la semantica già esistente, cioè ripristina anche il titolo di quello snapshot,
ma non rinomina la pagina né cambia il suo stato di cestinazione.

La rinomina non modifica ID, contenuto, cache, metadati Ubuntu, protezione,
cestinazione, riferimenti o file degli allegati. I link nel Markdown non sono
riscritti: gli URL degli allegati gestiti restano validi; i link relativi
alla posizione della pagina possono necessitare di un aggiornamento manuale.

L'indirizzo della pagina iniziale Documentazione è fisso (route /), quindi
non può essere rinominato né occupato da un alias. I percorsi di servizio
(/static e sottopercorsi, /ModificheRecenti, prefisso ~) non possono essere
destinazioni di nuove pagine o origini di redirect. Manteniamo il normalizzatore
esistente per tutti gli altri percorsi.

## Redirect

Il nuovo servizio /~redirect (Azioni → Gestione redirect) è riservato a
staff/admin per elencare, creare ed eliminare alias; non sono pagine wiki.
La consultazione di un vecchio URL pubblico è invece accessibile a tutti.

La tabella `page_redirects` contiene ID monotono, percorso di origine univoco,
ID della pagina di destinazione (FK RESTRICT), autore e data. L'alias punta
sempre a una pagina reale esistente: non è possibile farlo puntare a un altro
alias. La destinazione viene risolta dinamicamente tramite JOIN, quindi un
alias precedente segue tutte le successive rinomine della stessa pagina,
anche quando non si crea un nuovo alias.

Un normale GET al vecchio indirizzo risponde con HTTP 307 Temporary Redirect
e Cache-Control: no-store; niente 301 permanente, perché gli alias sono
modificabili. Gli URL di servizio (~modifica, ~storico, ~sorgente, ~allegati
e così via) continuano a richiedere il percorso canonico, anche per garantire
che operazioni di scrittura obsolete non vengano inoltrate. I link diretti ai
media /~media/ID/nome non dipendono dal percorso della pagina.

Pagine e redirect condividono lo stesso spazio dei nomi. Trigger SQLite in
entrambe le direzioni impediscono sovrapposizioni; controllo esplicito dentro
una transazione BEGIN IMMEDIATE riporta il conflitto all'utente. Anche un alias
che punta alla stessa pagina impedisce di rinominarla verso quel percorso:
occorre rimuovere esplicitamente l'alias prima della rinomina. La rimozione
manuale agisce sull'ID non riusabile del redirect, mai sul percorso o sulla
pagina destinataria.

La futura cancellazione definitiva dovrà considerare anche gli alias verso
la pagina. Il vincolo ON DELETE RESTRICT impedisce di perderli implicitamente.

## Stato, cronologia e concorrenza

La migrazione 20261219230000 crea gli alias e amplia revision_kind con
`rename`, ricostruendo le tabelle revisioni e associazioni storiche Ubuntu
come nella migrazione precedente, senza disattivare le FK.
Nuovo snapshot con commento automatico «/vecchio → /nuovo», data e autore,
visibile nello storico e nelle modifiche recenti. Le revisioni di tipo rename
rendono obsoleti gli editor aperti prima dell'operazione; quelle dei soli
allegati continuano a non invalidare una lease.

GET /~rinomina/{path}: form senza mutazioni. POST: token CSRF dedicato,
ID pagina e revisione attesa; BEGIN IMMEDIATE ricontrolla ruolo, ID, revisione,
lock vivo e disponibilità del percorso. Aggiornamento del path, nuovo alias
facoltativo e inserimento di revisione sono atomici. Cambio di stato o
modifica sopravvenuta richiede una nuova conferma. Nessuna modifica alle
17 migrazioni pregresse o alla versione del renderer.

## Collaudo

Server fermo; backup coerente del DB e dello storage, poi applicare la patch.

```sh
cargo check --locked
cargo test --locked
python3 tests/page_rename_migrations.py
cargo build --locked
python3 tests/page_rename_http.py
```

Il test HTTP usa un database e uno storage temporanei e richiede la porta
3000 libera. Consigliato ripetere anche page_lifecycle_http.py,
attachments_http.py e media_http.py prima del merge.

```sh
sqlx migrate run
sqlite3 wiki-lifecycle.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
sqlite3 wiki-lifecycle.db "SELECT r.source_path,p.path FROM page_redirects r JOIN pages p ON p.id=r.target_page_id ORDER BY r.source_path;"
```

Sono ora previste 18 migrazioni. Nel browser provare titolo automatico e
personalizzato, rinomina con/senza redirect, alias multipli, pagina cestinata,
sottopagine, lock, percorso già occupato e gestione manuale degli alias.
Verificare che gli allegati condivisi continuino a funzionare.
