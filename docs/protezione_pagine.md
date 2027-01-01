# Protezione delle singole pagine

## Interfaccia e permessi

Nel menu **Azioni → Altre azioni** della pagina o del suo storico,
staff e amministratori autorizzati trovano **Proteggi pagina** oppure
**Sblocca pagina**, secondo lo stato corrente. Il GET mostra una conferma;
solo il POST cambia lo stato. La motivazione è facoltativa, su una sola riga
(max 250 unità UTF-16), e viene conservata nel registro amministrativo.

Si utilizza il flag già esistente `pages.is_protected`. Non si tratta di
un'ulteriore ACL, né di un blocco temporaneo dell'editor:

- una pagina protetta resta leggibile da tutti secondo le regole del sito;
- soltanto staff/admin autorizzati possono modificare la pagina, ripristinarne
  revisioni o gestirne gli allegati;
- gli utenti fidati restano utenti ordinari per quanto riguarda questa ACL;
- la protezione vale per la singola pagina, non per le sue sottopagine;
- la protezione è distinta dalla cestinazione: staff/admin possono modificarla
  anche per una pagina cestinata, ma i permessi del cestino prevalgono finché
  essa non viene ripristinata;
- si applicano comunque le regole di moderazione globale: a livello 3 e
  durante la manutenzione lo staff non può cambiare la protezione, gli
  amministratori sì.

## Stato, concorrenza e audit

La nuova migrazione `20270101235900_add_page_protection_controls.sql`
aggiunge `pages.protection_version` (0 sulle pagine preesistenti), un
trigger che incrementa la versione soltanto al cambiamento del flag, e
la tabella `page_protection_changes`. Le migrazioni precedenti, le
protezione esistenti, i contenuti, le cache, i metadati e le revisioni
rimangono intatti.

La route `/~protezione/{*path}` normalizza il percorso e verifica la
sessione. Il token CSRF è vincolato a sessione esatta, ID pagina e versione
attesa. Il POST esegue nuovamente i controlli di sessione, contribuzione e
ruolo sotto `BEGIN IMMEDIATE`, verifica identità e versione, e imposta
uno stato esplicito, non un toggle. Una conferma obsoleta non può quindi
riapplicarsi nemmeno dopo un cambiamento A → B → A.

In caso di attivazione, il lock dell'editor della pagina viene rilasciato
se il titolare non può più contribuire alla pagina protetta. Un lock
staff/admin ancora autorizzato resta valido; gli altri lock del wiki
non vengono toccati. Uno user che aveva un modulo aperto non può salvare
o rinnovare il vecchio lock; dopo lo sblocco dovrà riacquisirlo.
Sbloccare non ricrea lock e non modifica il permesso globale.

L'aggiornamento del flag, l'incremento della versione, la liberazione
del lock e l'inserimento nel registro avvengono nella stessa transazione:
un errore annulla tutto. Non sono modificati il contenuto, la data di
ultimo aggiornamento, le cache o la cronologia editoriale.

Il **Registro amministrativo** (accesso admin) mostra le operazioni
di protezione/sblocco con operatore, percorso della pagina all'epoca
dell'intervento, data e motivazione. Conserva gli eventi dopo rinomina
o eliminazione definitiva; per le pagine eliminate manca il riferimento
alla pagina viva, ma rimane il percorso storico. Il registro può ora
contenere anche azioni effettuate dallo staff.

Usare l'interfaccia anziché l'UPDATE SQL diretto: un cambiamento SQL
incrementa la versione ma, come in precedenza, non costituisce un'azione
amministrativa registrata e non esegue la liberazione esplicita dei lock.

## Collaudo

A server fermo, con database di sviluppo dedicato:

```bash
sqlx migrate run
cargo check --locked
cargo test --locked
cargo clippy --locked --all-targets
cargo build --locked
python3 tests/page_protection_sql.py
python3 tests/page_protection_http.py
python3 tests/page_actions_http.py
sqlite3 -ifexists wiki-maintenance.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

I test utilizzano database temporanei. Coprono l'upgrade, il nuovo DB,
versioni obsolete, concorrenza SQLite, rollback in caso di audit fallito,
lock non autorizzati, lock staff/admin, accesso diretto, token CSRF,
allegati, indipendenza della cestinazione e delle sottopagine, moderazione
e manutenzione, Unicode, e conservazione dell'audit.

Per il test manuale scegliere una pagina non protetta: aprire l'editor
come user, proteggere la pagina da una finestra staff, controllare che
il vecchio editor non possa salvare e la lettura rimanga disponibile.
Verificare il menu con staff/admin e user, lo sblocco e il registro.
