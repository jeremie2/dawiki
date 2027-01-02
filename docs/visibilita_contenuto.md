# Visibilità del contenuto — implementazione e collaudo

**Stato: scrittura e lettura implementate; collaudo mirato Step 2
confermato sul branch. Da completare il collaudo trasversale Step 3
prima del merge.** Non è un sistema di ACL per gruppi né un sistema
di riservatezza completa.

## Semantica

- Visibilità per singola pagina, separata da protezione e cestinazione.
  Le sottopagine non ereditano lo stato.
- Staff e amministratori possono leggere il contenuto nascosto con una
  sessione valida. Possono cambiarne lo stato se autorizzati a contribuire
  secondo antispam e manutenzione. Gli utenti fidati
  continuano a essere utenti standard in termini di ruolo.
- Lo stato nascosto preclude le modifiche della pagina agli utenti standard,
  anche mediante ripristino di revisione o vecchio editor.
- Allegati **attivi sempre pubblici** nel wiki aperto: elenco e URL media,
  anche quando l'owner è una pagina nascosta. Le immagini condivise
  rimangono utilizzabili. Nessuna modifica alla regola globale di
  manutenzione, né all'accesso alle anteprime private del cestino.
- Gestire gli allegati di una pagina nascosta è riservato a staff/admin
  autorizzati: aggiunta, sostituzione, cestinazione, ripristino e rimozione
  sono operazioni scriventi e possono generare revisioni della pagina.
- Nascondere/mostrare non modifica titolo, percorso, testo, timestamp
  editoriale, cache, metadati, storico, allegati o protezione originaria.

## Migrazione

`20270102010000_add_page_content_visibility.sql` è additiva:

- `pages.is_hidden` (0/1, predefinito 0);
- `pages.visibility_version` (predefinito 0), incrementata da un trigger
  soltanto quando il flag cambia;
- `pages.effective_write_restricted`, colonna virtuale generata come
  `write_restricted <> 0 OR is_hidden <> 0`. La vecchia colonna
  `write_restricted`, che comprende protezione e cestinazione, non cambia;
- `page_visibility_changes` conserva attore, ID pagina nullable, percorso
  storico, vecchio/nuovo stato, data e motivazione facoltativa. Il registro
  amministrativo include gli eventi, accessibili ai soli admin.

I percorsi scriventi esistenti (editor, acquisizione/rinnovo/consumo lease,
ripristino revisioni, gestione allegati e anteprime del cestino collegate
all'owner) usano il flag effettivo. Il percorso pubblico degli allegati
attivi non lo usa.

GET/POST `/~visibilita/{*path}` sono raggiungibili sia direttamente sia
dal menu Azioni → Altre azioni (pagina e storico) con «Nascondi contenuto»
o «Mostra contenuto». Il token CSRF è separato da quello della protezione
e vincolato a sessione, ID e versione attesa.
Il POST controlla nuovamente sessione esatta, ruolo, policy scrivente
e identità della pagina sotto `BEGIN IMMEDIATE`. Le conferme obsolete
sono respinte (409), anche in caso A → B → A.

Quando viene impostato lo stato nascosto, eventuali lock della sola pagina
con owner non più autorizzato sono rimossi, senza toccare quelli ammessi.
Modifica del flag, versione, revoca e audit hanno un'unica transazione.
Se l'audit fallisce, tutto viene annullato. Mostrare nuovamente il contenuto
non ricrea lock. Non gestire il flag via SQL in uso ordinario: l'UPDATE
diretto incrementerebbe la versione, ma non eseguirebbe audit e revoca.

## Lettura e proiezioni pubbliche

La sessione esatta e il ruolo vengono risolti nello stesso snapshot
SQLite dal quale si leggono visibilità, contenuto o proiezioni.
`can_read_hidden` è distinto da `can_contribute`: staff e admin
continuano a leggere durante la modalità antispam, se il loro account
e la loro sessione sono validi; la manutenzione resta la barriera globale.

| Risorsa | Lettore senza accesso al contenuto |
|---|---|
| Pagina corrente, anche home e redirect | HTTP 200, titolo/percorso/categorie e «Contenuto temporaneamente riservato» |
| Sorgente, revisioni numerate e diff | HTTP 403, nessun materiale storico |
| Storico e modifiche recenti | Data, autore, numero e tipo dell'evento, senza commenti né link ai testi riservati |
| Ricerca | Titolo, percorso, categorie, filtri editoriali e sottopagine pubblici; nessun match full-text dovuto al Markdown nascosto |
| Pagina cestinata e lista del cestino | Stato/data/autore pubblici, motivazione riservata finché il contenuto è nascosto |
| Editor e suggerimenti di commenti | ACL di scrittura effettiva; suggerimenti solo da revisioni di pagine attualmente leggibili |
| Allegati | File attivi, URL e relazioni di utilizzo dei file attivi pubblici; riferimenti mancanti/inattivi ricavati dal testo nascosto non mostrati |

Le categorie correnti sono caricate separatamente per il placeholder:
non viene letto o mostrato il box con i dettagli guida/forum della pagina
riservata. I filtri per versione Ubuntu e categoria mantengono il significato
editoriale precedente; un filtro senza testo non è una ricerca di contenuti.

La pagina corrente esegue un lookup leggero dell'identità/ACL prima di
leggere la rappresentazione autorizzata per ID. Le query di contenuto
corrente, sorgente, revisione e diff hanno anche una condizione SQL sulla
visibilità. L'HTML e il TOC pregenerati rimangono nel database e sono usati
normalmente per le pagine leggibili: non si modifica la cache nascondendo o
mostrando la pagina. La verifica preliminare per il riuso della cache
durante il salvataggio confronta il Markdown solo per sessioni con
permessi sufficienti. Anche le motivazioni e i commenti pubblici sono
redatti lato query, non soltanto lato template.

Le viste di conferma e il registro amministrativo verificano la sessione
nello snapshot pertinente prima di leggere ragioni o altre informazioni.
Le risposte HTML dinamiche usano `Cache-Control: no-store`, incluse le
pagine oggi pubbliche che potrebbero diventare nascoste in seguito.
Questo non cambia la cache di rendering SQLite né le risorse statiche.

**Limiti deliberati:** la visibilità è lo stato corrente della pagina
e si applica a tutte le sue revisioni. Ripubblicandola ritornano leggibili
anche i vecchi testi e commenti. Il titolo/percorso corrente, il catalogo,
le immagini attive e la loro provenienza/utilizzo restano pubblici.
Non si possono ritirare copie già distribuite o richieste già autorizzate
in uno snapshot precedente al cambio di stato. Non adatto a materiale
che richieda una confidenzialità forte.

## Verifica

Con `.env` sul DB separato del branch e il server ordinario fermo:

```bash
sqlx migrate run
cargo check --locked
cargo test --locked
cargo clippy --locked --all-targets
cargo build --locked
python3 tests/page_visibility_sql.py
python3 tests/page_visibility_http.py
python3 tests/page_visibility_read_sql.py
python3 tests/page_visibility_read_http.py
python3 tests/search_sql.py
python3 tests/search_http.py
python3 tests/page_protection_sql.py
python3 tests/page_protection_http.py
sqlite3 -ifexists wiki-content-visibility.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

Gli script HTTP lavorano con database e storage temporanei e richiedono
la porta 3000 libera. I test delle migrazioni pregresse mantengono le
verifiche al loro limite storico; quando eseguono SQL Rust attuale,
aggiornano prima lo schema al livello corrente.

## Step 3 — Collaudo trasversale prima del merge

Il test `tests/page_visibility_integration_http.py` percorre le otto
combinazioni dei tre flag con le vere azioni HTTP, controllando lettura,
editor, revisioni, versioni dei flag, permessi di gestione e media condivisi.
Verifica inoltre il rifiuto delle conferme di un utente fidato rimaste aperte
prima del nascondimento, il ripristino di revisione e media da parte dello
staff, la rinomina con redirect, l'eliminazione e la ricreazione del vecchio
percorso senza ereditare identità o visibilità. Non richiede modifiche al DB
di sviluppo: come gli altri test HTTP usa un DB e uno storage temporanei.

Eseguire tutti i test HTTP sul nuovo binario, con il server normale fermo
(la suite include automaticamente il nuovo test):

```bash
(
    set -e
    for test in tests/*_http.py; do
        echo "=== $test ==="
        python3 "$test"
    done
)
```

Prima del merge, verificare manualmente su una pagina di prova nel DB
separato del branch (con almeno due revisioni e un allegato):

- Da staff/admin, nascondere la pagina dal menu «Altre azioni»; controllare
  l'indicatore e poter leggere il testo, lo storico e le vecchie revisioni.
- Da utente standard e da visitatore, anche in una finestra privata, vedere
  il titolo e il placeholder; il sorgente, le revisioni e il diff non devono
  essere leggibili. Verificare che un allegato attivo e una sottopagina
  indipendente restino raggiungibili.
- Provare a mostrare il contenuto di una pagina anche protetta: l'utente
  standard torna a leggere, ma non può modificare. Rimuovere la protezione
  e confermare la normale modifica. Ripristinare gli stati di partenza.
- Controllare menu e placeholder nei due temi, anche su mobile. Verificare
  home/redirect se presenti, evitando di modificare la home di un wiki in uso.
- Verificare l'integrità SQLite e l'albero Git. Accertarsi che `.env`, DB e
  storage degli allegati di collaudo non siano inclusi nel commit.

Lo Step 3 aggiunge solo test e documentazione, senza nuove migrazioni o
modifiche al codice di produzione.
