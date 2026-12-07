# Collaudo finale del refactoring dei metadati

**Data:** 7 dicembre 2026. Base verificata: ramo `refactor/page-metadata`,
ZIP completo `dawiki-refactor-page-metadata(5).zip`, commit riportato
`39082345ba84992edd629e5ea165be7343d7070d`. Questo step non modifica
codice applicativo, migrazioni, CSS, configurazione o dipendenze.

## 1. Verifiche automatiche e limiti

| Controllo | Risultato in ambiente di revisione |
|---|---|
| Integrità dello ZIP completo | OK |
| 10 migrazioni antecedenti al refactoring | Identiche byte per byte alla copia di partenza |
| Schema SQLite vuoto: 12 migrazioni | OK |
| Aggiornamento di uno schema precedente popolato (pagine e revisioni, utenti/sessioni, lock) | OK |
| Migrazione Pro/ESM con associazioni già presenti | OK |
| Vincoli, snapshot indipendenti, cancellazione a cascata, integrity_check e foreign_key_check | OK |
| Test Node dei metadati, indice e blocchi | OK |
| Scadenza del lock nei fusi Roma, New York e UTC, ora solare e legale | OK |
| Rust, SQLx e collaudo browser dell'archivio definitivo | Da confermare localmente |

Il test Python usa i file SQL effettivi e SQLite 3.53.1 nell'ambiente di
revisione. Non verifica il meccanismo di tracking/checksum di SQLx; le
prove applicative Rust restano indispensabili. Non è un audit di sicurezza.
Il precedente Step 5 ha ricevuto conferma positiva dei test dall'autore;
la visualizzazione locale del lock e una modifica da smartphone sono
state confermate nel browser nel corso dello sviluppo.

## 2. Comandi sulla macchina di sviluppo

Server fermo; controllare branch, stato Git e che il database configurato
in `.env` sia il database di prova, non quello della baseline.

```bash
git branch --show-current
git status
cargo check --locked
cargo test --locked
python3 tests/metadata_migrations.py
node tests/editor_metadata_ui.cjs
node tests/edit_lock_ui.cjs
node tests/wiki_index_ui.cjs
```

Python è facoltativo e serve solo al test SQL (libreria standard).
I test non devono accedere al database di lavoro. Prima di avviare il
server, salvare un backup distinto dei due database locali; se si usa
SQLite CLI, ad esempio (backup in una nuova directory privata fuori dal repository):

```bash
test -f wiki-metadata.db && test -f wiki.db
backup_dir=$(mktemp -d "$HOME/dawiki-premerge.XXXXXX")
sqlite3 wiki-metadata.db ".backup '$backup_dir/wiki-metadata.db'"
sqlite3 wiki.db ".backup '$backup_dir/wiki.db'"
sqlite3 "$backup_dir/wiki-metadata.db" "PRAGMA integrity_check;"
sqlite3 "$backup_dir/wiki.db" "PRAGMA integrity_check;"
printf '%s\n' "$backup_dir"
```

Fermarsi se i file sorgente non esistono, un comando fallisce o uno dei
controlli non restituisce `ok`. Conservare il percorso dei backup.

Con il server ancora fermo verificare il database del branch:

```bash
sqlite3 wiki-metadata.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
sqlite3 wiki-metadata.db "SELECT version, success FROM _sqlx_migrations ORDER BY version;"
sqlite3 wiki-metadata.db "SELECT COUNT(*) FROM ubuntu_releases;"
```

Attesi: `ok`, nessuna riga da foreign_key_check, 12 migrazioni completate
(success = 1), 45 serie del catalogo iniziale. Quindi:

```bash
cargo run --locked
```

## 3. Checklist manuale (pagine di prova)

- [x] Creare una pagina senza metadati: nessuna barra.
- [x] Creare/modificare con sole versioni, solo forum, entrambi.
- [x] Provare standard, Pro, obsolete e combinazioni; prevale il miglior gruppo.
- [x] Form: scelte pregresse conservate, rimozione esplicita, URL non valido rifiutato.
- [x] Modificare solo metadati: nuova revisione; ripetere senza cambiamenti: nessuna.
- [x] Verificare storico, diff, ripristino di testo e metadati e sorgente.
- [x] Controllare che due schede/utenti (ciao e bau) non possano sovrascriversi.
- [x] Annullamento, scadenza/riacquisizione e mantenimento di testo e metadati.
- [x] Messaggio di lock occupato con ora locale; il rinnovo resta funzionante.
- [x] Verificare permessi su pagina protetta e link contestuali di navigazione.
- [x] IND, IND-2 e IND-3 in anteprima e pubblicazione; nessun pulsante UBU/FORUM.
- [x] I vecchi tag rimasti nel Markdown sono testo ordinario; separare IND
      con riga vuota se necessario. Nessuna conversione automatica dello storico.
- [x] ModificheRecenti, breadcrumb, menu Azioni e sorgente.
- [x] Verifica visiva chiaro/scuro, desktop e telefono (ADB già collaudato).
      Ritocchi mobile ulteriori sono un intervento separato, salvo regressioni bloccanti.

## 4. Merge (soltanto dopo il collaudo e la decisione dell'autore)

Il branch rimane sotto il controllo dell'autore. Committare i file dello
Step 6 e pubblicare il branch, verificare che la working tree sia pulita.
Non committare database, backup o `.env`. Verificare che anche i nomi
dei backup siano ignorati o conservarli fuori dal repository.

Fermare il server. Il merge del codice non unisce i database e non deve
essere usato per sostituirli. Conservare `wiki.db` e `wiki-metadata.db`
separati finché non si sceglie quale usare sulla nuova main; l'avvio di
main aggiornerà il database indicato da DATABASE_URL. Usare inizialmente
la copia già migrata e collaudata, mantenendo intatto il vecchio wiki.db.

```bash
git status
git switch main
git pull --ff-only
git merge --no-ff refactor/page-metadata
```

Se si presentano conflitti o il pull non è fast-forward, fermarsi e
esaminare lo stato; non usare reset distruttivi. Ripetere i test sul
risultato del merge, controllare DATABASE_URL e le migrazioni, poi avviare
il server. Solo dopo il buon esito eseguire `git push origin main`.
Conservare il branch di refactoring e i backup per ora.

## 5. Passi successivi (fuori dallo Step 6)

Misurare il costo effettivo di parsing e sanificazione, confrontando
rendering su richiesta e HTML pre-generato con lo stesso insieme di
pagine. La nuova barra dipende da metadati e date del catalogo e deve
restare dinamica, indipendentemente dall'eventuale cache del corpo.
Affrontare in un intervento separato anche i ritocchi per schermi stretti.
