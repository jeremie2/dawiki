# Visibilità del contenuto — Step 1

**Stato: fondazione backend, solo collaudo locale.** Il flag limita già la
scrittura, ma la lettura del testo, del sorgente, delle revisioni, dei diff e
la ricerca **non sono ancora protette**. Non distribuire questa versione né
usarla per materiale riservato. Lo Step 2 completerà le vie di lettura e
abiliterà le azioni nel menu.

## Semantica

- Visibilità per singola pagina, separata da protezione e cestinazione.
  Le sottopagine non ereditano lo stato.
- Staff e amministratori possono cambiare lo stato se autorizzati a
  contribuire secondo antispam, sessione e manutenzione. Gli utenti fidati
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

GET/POST `/~visibilita/{*path}` sono raggiungibili direttamente per il
collaudo locale, ma non dal menu Azioni. Il modulo contiene un avviso
esplicito che la lettura non è ancora protetta. Il token CSRF è separato
da quello della protezione e vincolato a sessione, ID e versione attesa.
Il POST controlla nuovamente sessione esatta, ruolo, policy scrivente
e identità della pagina sotto `BEGIN IMMEDIATE`. Le conferme obsolete
sono respinte (409), anche in caso A → B → A.

Quando viene impostato lo stato nascosto, eventuali lock della sola pagina
con owner non più autorizzato sono rimossi, senza toccare quelli ammessi.
Modifica del flag, versione, revoca e audit hanno un'unica transazione.
Se l'audit fallisce, tutto viene annullato. Mostrare nuovamente il contenuto
non ricrea lock. Non gestire il flag via SQL in uso ordinario: l'UPDATE
diretto incrementerebbe la versione, ma non eseguirebbe audit e revoca.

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
python3 tests/page_protection_sql.py
python3 tests/page_protection_http.py
sqlite3 -ifexists wiki-content-visibility.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

Gli script HTTP lavorano con database e storage temporanei e richiedono
la porta 3000 libera. I test delle migrazioni pregresse mantengono le
verifiche al loro limite storico; quando eseguono SQL Rust attuale,
aggiornano prima lo schema al livello corrente.

## Step 2 (non implementato qui)

- Azioni «Nascondi contenuto» e «Mostra contenuto» nel menu con la
  conferma definitiva; sostituire l'avviso provvisorio del modulo.
- Placeholder con titolo/breadcrumb e messaggio «Contenuto temporaneamente
  riservato» per visitatori e utenti standard, lasciando ricerca per
  titolo, categorie e sottopagine accessibili.
- Autorizzazione di lettura lato backend, valutata nello stesso snapshot
  del dato letto; nessun Markdown/HTML/TOC nascosto passato a Tera per
  utenti non autorizzati. Staff e admin leggono anche quando la modalità
  antispam impedisce loro di contribuire; la manutenzione resta globale.
- Sorgente, revisioni, diff e full-text: impedire esposizione del testo
  nascosto, incluse cache e snippet; evitare informazioni di revisioni
  nei commenti dello storico, modifiche recenti e ogni altro elenco
  pubblico. Controllare cause di cestinazione, link a revisioni, commenti
  suggeriti nell'editor e altre proiezioni testuali.
- Conservare l'accesso pubblico agli allegati attivi e ai riferimenti
  condivisi; non interpretare lo stato nascosto come una riservatezza
  completa. Verificare anche la resa delle informazioni di protezione
  quando la pagina è contemporaneamente nascosta.
- Collaudo HTTP completo con marcatori testuali distinti (contenuto,
  sorgente, revisioni, commenti, metadati), sessioni e ruoli diversi.
