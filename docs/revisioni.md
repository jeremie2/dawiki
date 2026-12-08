# Sistema delle revisioni

## 1. Perché conservare le revisioni

Un wiki è un documento collaborativo: ogni salvataggio significativo deve poter essere consultato, confrontato e, se necessario, ripristinato. Il ripristino è una normale modifica, non una cancellazione della storia.

Dawiki conserva il Markdown completo di ogni revisione, anziché una sequenza di differenze. Si usa più spazio, ma si può leggere qualsiasi versione senza ricostruire tutte le modifiche intermedie. Le differenze vengono calcolate soltanto quando richieste.

## 2. Le due tabelle

`pages` contiene lo stato corrente; `page_revisions` contiene le copie storiche. Il percorso e la protezione appartengono alla pagina, non alla revisione.

```text
pages                         page_revisions
id = 12  ──────────────────── page_id = 12, revision_number = 1
path = Hardware/Video         page_id = 12, revision_number = 2
markdown = testo C            page_id = 12, revision_number = 3
                              (testo A, B, C rispettivamente)
```

La migrazione `20261129190000_create_page_revisions.sql` crea la tabella e inizializza la storia delle pagine esistenti:

```sql
CREATE TABLE page_revisions (
    id INTEGER PRIMARY KEY,
    page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    revision_number INTEGER NOT NULL CHECK (revision_number > 0),
    title TEXT NOT NULL,
    markdown TEXT NOT NULL,
    author_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (page_id, revision_number)
);
```

La migrazione `20261201210000_add_revision_comment.sql` aggiunge `comment TEXT`, che può essere NULL. La successiva migrazione dei metadati aggiunge `forum_topic_id` a entrambe le tabelle e le associazioni Ubuntu indipendenti per pagina e revisione (vedi [metadati.md](metadati.md)).

- `id` identifica una riga in tutta la tabella; `revision_number` identifica una versione all'interno di una pagina. Due pagine possono avere entrambe una revisione 1.
- `UNIQUE` impedisce due revisioni con lo stesso numero per la stessa pagina.
- `ON DELETE CASCADE` lega la storia alla vita della pagina: una futura cancellazione fisica della pagina eliminerebbe anche la storia.
- `ON DELETE SET NULL` conserva la revisione se viene cancellato l'utente, ma non il suo riferimento. Il nickname viene letto dalla tabella `users`, non congelato nella revisione.

Le pagine già presenti ricevono una revisione 1 con il loro `updated_at` e autore sconosciuto. Non si inventano revisioni precedenti o autori. Le vecchie revisioni non hanno commento.

## 3. Salvataggio e transazioni

I principali handler si trovano in `src/routes/pages.rs`. L'editor (`static/js/editor_n_buttons.js`) invia un JSON deserializzato da `SavePagePayload`:

```json
{"path":"Hardware/Video","markdown":"## Introduzione\nTesto","comment":"Aggiornata la guida","metadata":{"versions":["24.04"],"forum_url":""}}
```

`#[serde(default)]` permette di omettere il commento. `normalize_revision_comment()` elimina gli spazi alle estremità, restituisce `None` per un testo vuoto e rifiuta commenti multilinea o superiori a 250 unità UTF-16 (come il limite HTML; alcuni emoji occupano due unità).

Il campo del commento propone fino a 20 commenti distinti già registrati
nelle revisioni dello stesso utente, dal più recente, tramite un elemento
HTML `datalist`. Si può sempre scrivere un commento nuovo o lasciarlo vuoto.
I suggerimenti non dipendono dalla cronologia dei form del browser: li legge
`recent_comments()` in `src/revision_store.rs`, con l'id dell'utente
autenticato. Entrambi gli editor sono serviti con `Cache-Control: no-store`.
Non si salva una cronologia separata né si modificano i lock. La resa dei
suggerimenti dipende dal browser; la loro assenza non impedisce il salvataggio.

L'editor invia anche l'oggetto `metadata`, che rimane facoltativo per i
client precedenti: quando manca, la modifica conserva le informazioni correnti. Vedi [metadati.md](metadati.md).

`create_page()` inserisce la pagina e i metadati eventuali, poi chiama
`append_revision()` usando l'id appena creato. `update_page()` (in
`src/routes/editing.rs`) consuma prima il lock con `consume_for_save()`,
verificando autore, revisione di partenza, permessi, percorso e scadenza.
Validati i metadati, chiama `update_snapshot()` in `src/revision_store.rs`.
Se titolo, Markdown e metadati normalizzati coincidono, non aggiorna la data
né crea una nuova revisione. Un commento diverso da solo non genera una
revisione. Il commit libera comunque il lock.

### append_revision()

La funzione comune riceve una transazione già aperta dal chiamante, l'id della
pagina, l'autore e il commento. Copia titolo, Markdown e topic direttamente da
`pages`:

```sql
INSERT INTO page_revisions (page_id, revision_number, title, markdown,
                            author_id, created_at, comment, forum_topic_id)
SELECT id, (SELECT COALESCE(MAX(revision_number), 0) + 1
            FROM page_revisions WHERE page_id = pages.id),
       title, markdown, ?, updated_at, ?, forum_topic_id
FROM pages WHERE id = ?
RETURNING id
```

`MAX` restituisce il numero maggiore; se non esistono revisioni restituisce NULL.
`COALESCE` sostituisce NULL con 0. Aggiungendo 1 si ottiene il numero successivo.
L'id restituito da RETURNING serve a copiare le associazioni Ubuntu presenti
in `page_ubuntu_releases` dentro `page_revision_ubuntu_releases`.

La firma usa `&mut sqlx::Transaction<'_, sqlx::Sqlite>`: la funzione prende in
prestito la transazione, senza possederla. `&mut **tx` consente di usare la
connessione sottostante come executor SQLx. Il chiamante esegue `commit()`
soltanto dopo tutte le scritture. Se una fallisce, la transazione non confermata
viene annullata, incluso il consumo del lock. Non deve esistere una pagina
aggiornata senza la corrispondente revisione.

SQLite serializza le scritture; il lock temporaneo protegge anche il periodo
di permanenza nell'editor, come descritto in [blocchi_modifica.md](blocchi_modifica.md).

## 4. Consultazione

| Metodo e URL di esempio | Handler | Template |
|---|---|---|
| GET `/~storico/Hardware/Video` | `view_history()` | `page_history.html` |
| GET `/~revisione/2/Hardware/Video` | `view_revision()` | `page_view.html` |
| GET `/~diff/Hardware/Video?old=1&new=3` | `view_diff()` | `page_diff.html` |
| GET `/~ripristina/2/Hardware/Video` | `show_restore_form()` | `page_restore.html` |
| POST `/~ripristina/2/Hardware/Video` | `restore_revision()` | Redirect allo storico |

Le route sono dichiarate in `src/main.rs`. `Path((number, raw_path))` estrae due valori: per `/~revisione/2/Hardware/Video` sono `2` e `Hardware/Video`. Il segmento wildcard `{*path}` deve stare alla fine. Il percorso viene normalizzato prima delle query.

`view_history()` recupera l'id della pagina, poi le revisioni in ordine decrescente. `RevisionSummary` contiene solo numero, autore, data e commento: non serve caricare tutti i Markdown per costruire la tabella. `LEFT JOIN users` conserva anche le righe senza autore. `sqlx::FromRow` permette di convertire le colonne in campi Rust; `Serialize` permette di inserirli nel contesto Tera.

`view_revision()` carica invece `RevisionRow`, che contiene anche titolo, Markdown e numero corrente (calcolato con `MAX`). Chiama `render_markdown()` e `page_view_context()` come nella vista ordinaria, poi inserisce `show_revision` e `revision` nel contesto. Il template mostra l'avviso, le informazioni di revisione e le versioni Ubuntu e il forum del relativo snapshot, quando presenti. Il sorgente storico resta invariato, ma viene interpretato dal parser attuale: l'aspetto grafico può cambiare. Eventuali residui UBU/FORUM precedenti al refactoring sono testo Markdown normale; gli snapshot non vengono riscritti.

Le viste sono pubbliche, comprese quelle delle pagine protette: la protezione attuale riguarda solo la scrittura. Le future ACL di lettura dovranno coprire tutte queste route.

## 5. Confronto (diff)

Nello storico si scelgono due revisioni con i pulsanti radio; le ultime due sono preselezionate. `Query<DiffQuery>` deserializza `old` e `new` dalla query string. Per esempio `?old=1&new=3` produce due interi, 1 e 3. Il server richiede `old > 0` e `new > old` e verifica che entrambe le revisioni esistano nella stessa pagina.

La crate `similar` confronta il Markdown riga per riga:

```rust
let diff = TextDiff::from_lines(old, new);
```

`diff_lines()` percorre `iter_all_changes()` e converte ogni risultato in `DiffLine`. Le varianti `Equal`, `Delete`, `Insert` diventano rispettivamente `equal`, `removed`, `added` e i simboli spazio, `-`, `+`.

Esempio:

```text
prima:        dopo:
## Guida      ## Guida
  testo A       testo B

vecchia nuova segno testo
1       1           ## Guida
2             -       testo A
        2     +       testo B
```

Gli indici della libreria partono da zero, quindi `.map(|i| i + 1)` li trasforma in numeri di riga leggibili. `Option<usize>` rappresenta l'assenza del numero sul lato in cui la riga non esiste. Si rimuovono solo CR/LF terminali dal testo mostrato, non l'indentazione. Tera applica l'escaping: il Markdown è testo, non HTML da interpretare. Se i titoli differiscono, il template li mostra separatamente. Versioni Ubuntu e discussione vengono confrontate e mostrate separatamente dal Markdown, anche se il testo è identico.

Il limite è di 1.000.000 byte complessivi di Markdown, non caratteri. `spawn_blocking()` sposta il confronto CPU-intensive fuori dai thread asincroni di Tokio; non rende il calcolo gratuito né impone un limite temporale. Si mostrano anche le righe uguali, senza evidenziare le singole parole o esplicitare le differenze di fine riga.

## 6. Ripristino

Chi può modificare una pagina può ripristinarla: utente autenticato per pagine ordinarie, staff/admin per quelle protette. Non esiste un permesso speciale per il proprietario di un percorso personale.

Il GET mostra il form soltanto per una revisione precedente a quella corrente. Il POST esegue l'operazione. `RestoreForm` riceve `expected_revision`, `page_id`, `csrf` e `comment`. Il numero da ripristinare viene dall'URL. I campi nascosti non sono dati fidati: il server li ricontrolla.

`restore_form_token()` in `src/routes/auth.rs` deriva dal token di sessione un hash del testo `restore:{token}`. Il POST verifica la sessione e confronta il token del form con quello derivato dal cookie. Questa protezione CSRF è specifica del ripristino, non una garanzia per tutte le operazioni del sito.

`restore_revision()` normalizza il commento; se vuoto usa `Ripristinata la revisione N`.
Apre una transazione e usa `RESTORE_GUARD_SQL`: un UPDATE che non cambia i valori,
ma riserva la scrittura in SQLite soltanto se:

- percorso e id corrispondono alla pagina;
- l'utente esiste e ha il permesso di scrittura;
- il numero corrente è ancora quello confermato nel form;
- non ci sono lock attivi sulla pagina;
- la revisione richiesta esiste.

Se l'UPDATE restituisce un id, carica lo snapshot storico (titolo, Markdown,
forum e serie Ubuntu) e chiama la stessa `update_snapshot()` del salvataggio.
La funzione crea una revisione solo se almeno uno dei valori differisce. Se
la guardia fallisce, una query distingue gli errori e i conflitti. In caso
di revisione o id cambiati viene annullata la transazione e si torna al form
con `?changed=1`. Se tutto è identico non cambia neppure la data.
Il POST riuscito torna allo storico.

```text
Rev. 1 = A
Rev. 2 = B   ─────────┐
Rev. 3 = C            │
Rev. 4 = D            │
Rev. 5 = B   ◀────────┘  Ripristinata la revisione 2
```

Le revisioni 1–4 non vengono riscritte. Se ciao apre la conferma quando la corrente è 4 e bau salva la 5, il controllo `expected_revision = 4` non passa. Ciao deve verificare la nuova situazione e confermare nuovamente. Questo controllo è indipendente dal lock dell'editor: il ripristino verifica anche l'assenza di blocchi attivi nella stessa UPDATE.

## 7. Date e fusi orari

SQLite usa `CURRENT_TIMESTAMP` in UTC, ad esempio `2026-12-03 17:12:30`. I template `page_history.html` e `page_view.html` lo rappresentano con un elemento `time` dotato di `data-relative-date` e un attributo `datetime` ISO con suffisso Z: `2026-12-03T17:12:30Z`.

`static/js/relative_dates.js`, caricato da `base.html`, converte la data con `new Date(element.dateTime)`. `Date.now()` e `getTime()` restituiscono millisecondi; la differenza divisa per 1000 e arrotondata per difetto dà i secondi trascorsi.

`Intl.RelativeTimeFormat` produce testo italiano in minuti, ore o giorni. Sotto 60 secondi appare «Pochi istanti fa»; da 30 giorni (30 × 86400 secondi) appare una data assoluta. Anche le date future di oltre cinque secondi sono mostrate in formato assoluto. `Intl.DateTimeFormat` genera il tooltip nel fuso del browser, senza modificare il database. Il testo si aggiorna ogni 30 secondi localmente, senza richieste HTTP. Senza JavaScript rimane il testo UTC originale.

## 8. Verifiche e sviluppi futuri

Per ispezionare lo storico senza modificare il database (sostituire `wiki.db` se necessario):

```bash
sqlite3 wiki.db "SELECT p.path, r.revision_number, u.nickname, r.created_at, r.comment FROM page_revisions r JOIN pages p ON p.id=r.page_id LEFT JOIN users u ON u.id=r.author_id ORDER BY p.path,r.revision_number;"
```

`cargo test` comprende `comparison_preserves_numbers_and_indentation`, che controlla un diff di tre righe. Per il collaudo manuale creare una pagina, salvarla senza cambiamenti, modificarla, confrontare revisioni e ripristinarne una; verificare autore, commento, date e numero. Provare anche utenti anonimi, pagine protette e una conferma di ripristino diventata obsoleta. Per simulare una data vecchia senza alterare SQLite si può cambiare temporaneamente l'attributo `datetime` con gli strumenti sviluppatore del browser e attendere l'aggiornamento dello script.

Il lock temporaneo dell'editor ora protegge anche il salvataggio e il ripristino; per i dettagli e le funzioni ancora da integrare vedi [blocchi_modifica.md](blocchi_modifica.md). Restano inoltre le ACL di lettura, la moderazione e la rimozione straordinaria di revisioni contenenti dati sensibili. Quest'ultima dovrà considerare anche diff, URL diretti e backup. Non è implementata una cancellazione selettiva delle revisioni. L'attuale prototipo non è destinato alla produzione.
