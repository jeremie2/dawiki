# Blocchi temporanei di modifica

## 1. Obiettivo

Mentre ciao modifica una guida, bau può leggerla ma non modificarla o
ripristinarla. Il blocco è temporaneo: se l'editor viene abbandonato,
dopo cinque minuti un altro utente potrà acquisirlo.

Il modulo `src/edit_locks.rs` gestisce le query. Gli handler HTTP
della modifica sono separati in `src/routes/editing.rs`. La protezione
ora è attiva e comprende il rinnovo automatico durante l’attività.

## 2. La tabella

| Campo | Significato |
|---|---|
| `page_id` | Identificativo della pagina. È anche la chiave primaria. |
| `user_id` | Utente che detiene il blocco. |
| `lock_token_hash` | Hash SHA-256 del token casuale dell'editor. |
| `base_revision` | Numero della revisione dal quale parte la modifica. |
| `acquired_at` | Data di acquisizione, in UTC. |
| `expires_at` | Data di scadenza, in UTC. |

La chiave primaria impedisce che esistano due righe per la stessa pagina.
Un blocco scaduto può rimanere nella tabella: non ostacola una nuova
acquisizione, che lo sostituisce. Non serve un processo di pulizia periodico
per il corretto funzionamento. Le chiavi esterne eliminano il blocco se
la relativa pagina o il relativo utente vengono eliminati.

Il token distingue anche due schede aperte dallo stesso utente. Viene
generato da 32 byte casuali e convertito in 64 caratteri esadecimali.
Nel database si conserva soltanto il suo hash, come avviene per le sessioni.
Non sostituisce il login: le future route dovranno ricavare l'identità
dalla sessione autenticata e proteggere le richieste che modificano lo stato.

## 3. Le funzioni

| Funzione | Compito |
|---|---|
| `acquire()` | Ottiene un nuovo blocco, se possibile. |
| `renew()` | Prolunga un blocco ancora valido di cinque minuti da adesso. |
| `release()` | Elimina il blocco corrispondente esattamente a pagina, utente e token. |
| `active_lock()` | Recupera nickname e scadenza di un blocco attivo. |
| `consume_for_save()` | Verifica e consuma il blocco nella transazione di salvataggio. |

Le funzioni ricevono una connessione SQLite mutabile
(`&mut SqliteConnection`): così il chiamante potrà eseguirle anche
all'interno di una transazione, senza aprire una seconda connessione.

### Acquisizione

Una soluzione ingenua sarebbe leggere la tabella e successivamente inserire
il blocco. Tra le due operazioni, però, un altro utente potrebbe intervenire.

`ACQUIRE_SQL` usa invece una sola istruzione:

```sql
INSERT INTO ...
SELECT ...
ON CONFLICT(page_id) DO UPDATE SET ...
WHERE page_edit_locks.expires_at <= CURRENT_TIMESTAMP
RETURNING expires_at
```

- Il SELECT fornisce i valori da inserire solo se la pagina esiste,
  l'utente può modificarla e la revisione di partenza è quella corrente.
- Se non c'è una riga per la pagina, SQLite la inserisce.
- Se c'è già una riga, SQLite la sostituisce solo se è scaduta.
- RETURNING restituisce la scadenza soltanto se l'operazione ha avuto successo.

Il tipo restituito da Rust è `Result<Option<EditLease>, sqlx::Error>`.
`Ok(Some(...))` indica che il blocco è stato acquisito;
`Ok(None)` che una delle condizioni non è stata soddisfatta;
`Err(...)` che SQLite ha restituito un errore.

### Rinnovo e rilascio

Il rinnovo verifica anche che il blocco non sia scaduto, che la revisione
sia ancora corrente e che l'utente conservi il permesso di modifica.
Il rilascio cerca la corrispondenza esatta del token.

Esempio con due editor aperti da ciao:

```text
17:00  Scheda A  acquisisce il token A (scadenza 17:05)
17:05  Token A scaduto
17:06  Scheda B  acquisisce il token B (scadenza 17:11)
17:07  Scheda A  invia in ritardo il rilascio del token A
       Nessuna riga eliminata: nella tabella è presente il token B
```

Il controllo della sola coppia pagina-utente non sarebbe sufficiente:
entrambe le schede appartengono a ciao.

## 4. Test

```bash
cargo test edit_locks
```

Facoltativamente, se è installato Node.js, si può eseguire anche
`node tests/edit_lock_ui.cjs`: simula il DOM, la rete e il passaggio
del tempo senza attendere realmente cinque minuti. Non introduce una
dipendenza Node.js nel funzionamento del wiki.

I test Rust lavorano su un database SQLite in memoria, applicano le vere
migrazioni e non utilizzano il database del wiki. La scadenza viene
simulata aggiornando la data direttamente nel database di test.

Per ispezionare la struttura del database locale dopo `cargo run`:

```bash
sqlite3 wiki.db ".schema page_edit_locks"
```

Per osservare un blocco mentre un editor è aperto:
```bash
sqlite3 -header -column wiki.db "SELECT page_id, user_id, base_revision, expires_at FROM page_edit_locks;"
```


## 5. Apertura e salvataggio dell’editor

Il GET `/~modifica/Pagina` recupera Markdown, id e revisione corrente.
Il template contiene questi identificativi e un token CSRF derivato
dalla sessione (distinto da quello del ripristino).
Inizialmente il testo è in sola lettura. JavaScript esegue il POST
`/~blocco/acquisisci`; se riceve il token, abilita i comandi di modifica.
Il GET non acquisisce blocchi: un prefetch HTTP non deve occupare la pagina.

Il POST di salvataggio contiene anche id, revisione, token del blocco e
token CSRF. Il server non si fida di questi valori: ricava l'utente dalla
sessione e li verifica contro SQLite.

`consume_for_save()` esegue il DELETE condizionale come **prima scrittura**
della transazione. Controlla pagina, percorso, titolare, token, scadenza,
revisione corrente e permesso di modifica.

```text
BEGIN
  DELETE del blocco valido (RETURNING page_id)
  UPDATE della pagina e dei metadati, se almeno un valore è cambiato
  INSERT della revisione, solo se necessario
COMMIT
```

Fino al COMMIT nessun altro scrittore può acquisire il blocco consumato.
Se l'UPDATE o l'INSERT fallisce, il rollback ripristina anche il blocco.
Se il Markdown e i metadati normalizzati sono identici, si libera il blocco senza creare revisioni. Un errore di validazione dei metadati dopo il consumo del blocco annulla la transazione, conservando il lock.
Il POST senza un blocco valido non salva nulla, nemmeno se arriva da
un amministratore. Un errore lascia il testo e i metadati nell’editor.

Il ripristino esclude i blocchi attivi direttamente nella sua istruzione
di guardia (UPDATE senza cambiamenti), prima di confrontare gli snapshot,
anche se la conferma era stata aperta prima dell'acquisizione.
Il GET di ripristino mostra anch'esso un messaggio se la pagina è occupata.
La lettura ordinaria, il sorgente, la cronologia e i diff rimangono pubblici.

Il pulsante Annulla rilascia il blocco tramite POST
`/~blocco/rilascia`, dopo l'eventuale conferma di abbandono delle modifiche.
Se la rete cade, o si chiude il tab senza annullare, vale la scadenza
naturale. Le altre route di navigazione non rilasciano ancora il blocco.

## 6. Rinnovo, scadenza e riacquisizione

Il file `static/js/edit_lock.js` coordina il ciclo di vita del blocco.

- Il server comunica la durata del blocco (300 secondi), oltre alla
  scadenza UTC memorizzata in SQLite.
  Se la pagina è già occupata, il POST di acquisizione restituisce HTTP 409
  con JSON (`code: "lock_held"`, `nickname`, `expires_at` ISO 8601 con
  suffisso Z, `message` testuale di fallback). Il browser usa
  `Intl.DateTimeFormat` per mostrare la scadenza nel fuso orario del dispositivo,
  includendo l'ora legale quando applicabile. Gli altri conflitti restano
  messaggi testuali. La conversione è esclusivamente di presentazione:
  countdown, rinnovo, confronto e scadenza del lock continuano come prima.
- Il client calcola un conto alla rovescia prudenziale a partire
  dall'inizio della richiesta, non dalla ricezione della risposta.
  Sottrae anche un secondo, per la precisione dei timestamp SQLite.
  Usa il minore fra il tempo restante calcolato con l'orologio
  di sistema e quello monotono (`performance.now()`).
- Ogni 30 secondi controlla se ci sono state interazioni con l’editor (incluse le modifiche ai metadati)
  dopo l'ultimo rinnovo confermato e negli ultimi 60 secondi. Solo se
  la scheda è visibile e c'è attività recente invia un nuovo POST a
  `/~blocco/rinnova`. Il semplice fatto di lasciare una scheda
  aperta non è sufficiente per mantenere il blocco.
- Nell'ultimo minuto appare l'avviso e il pulsante Rinnova blocco, utile
  anche mentre si legge l'anteprima senza modificare il testo.
- Un rinnovo fallito per problemi di rete conserva la scadenza
  già nota; non concede altri cinque minuti senza risposta del server.
- Alla scadenza il testo e il commento diventano in sola lettura,
  ma sono ancora selezionabili e copiabili. Le caselle delle versioni
  diventano non modificabili e il link del forum rimane copiabile in sola
  lettura. Si disabilita Salva.
  Riacquisisci blocco tenta una nuova acquisizione usando l'id e la
  revisione originali, senza ricaricare la pagina.

Per esempio, ciao comincia a modificare la revisione 7. Se lascia passare
cinque minuti senza attività e bau modifica e salva la revisione 8,
ciao non potrà riacquisire il blocco sulla revisione 7. Il suo testo
e i suoi metadati rimangono disponibili per il confronto e il recupero manuale. Se invece
nessuno ha salvato nel frattempo e il blocco è libero, ciao può
riacquisirlo e continuare da dove era arrivato.

L'endpoint di rinnovo verifica nuovamente la sessione, il CSRF,
l'identità del titolare, il token, la scadenza e il permesso di
modifica, insieme alla revisione di partenza. Il controllo della
scadenza in JavaScript è soltanto un ausilio per l'interfaccia: il
server controlla comunque la validità del blocco nel salvataggio.

I pulsanti Salva e Annulla vengono temporaneamente disabilitati durante
le richieste di acquisizione/rinnovo per evitare sovrapposizioni fra le
operazioni di rete. Le richieste dei blocchi hanno un timeout di rete
di dieci secondi. Il rinnovo è sospeso durante il salvataggio.

Non esiste ancora un salvataggio locale persistente delle bozze: non
ricaricare o chiudere una scheda contenente testo o metadati non salvati.

## 7. Sviluppi successivi

`active_lock()` è una lettura informativa: da sola non garantisce
l'autorizzazione a scrivere. Tutti i nuovi handler che in futuro
modificheranno pagine esistenti dovranno rispettare il blocco.
