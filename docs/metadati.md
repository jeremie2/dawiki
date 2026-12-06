# Metadati di pagina — Step 1

In questo step definiamo il modello dati e le regole di validazione.
Non cambia ancora il comportamento del wiki: le route attuali, l'editor,
il parser dei tag speciali, i permessi e i blocchi di modifica rimangono invariati.
Non assegnare manualmente metadati alle pagine di prova prima dello Step 2:
le route della baseline non li copiano ancora nelle nuove revisioni.

## Schema

| Tabella | Nuovi dati o funzione |
| --- | --- |
| `pages` | Colonna facoltativa `forum_topic_id` |
| `page_revisions` | Colonna facoltativa `forum_topic_id`, appartenente allo snapshot |
| `ubuntu_releases` | Catalogo di serie Ubuntu: versione, flag LTS, data di pubblicazione e scadenza del supporto standard |
| `page_ubuntu_releases` | Associazioni fra una pagina e le serie con cui è verificata |
| `page_revision_ubuntu_releases` | Associazioni indipendenti per ogni revisione, identificate da `page_revisions.id` |

La nuova migrazione non modifica quelle già applicate. Le pagine e revisioni
esistenti mantengono Markdown, titolo, data, commenti e autore; i due nuovi campi
forum valgono NULL e le associazioni sono inizialmente vuote. I lock restano
invariati.

Una relazione molti-a-molti evita una lista separata da virgole e agevola le
ricerche future per versione. Le chiavi primarie composte impediscono duplicati;
le chiavi esterne impediscono riferimenti a pagine, revisioni e release inesistenti.
L'eliminazione di una pagina elimina le sue associazioni e, per le regole già
esistenti, le revisioni e le loro associazioni. Non si eliminano release dal
catalogo: la fine del supporto non equivale alla cancellazione del riferimento.
Le chiavi esterne impediscono di eliminare una release ancora utilizzata.

I campi forum contengono esclusivamente ID interi positivi; NULL significa nessuna
discussione. Il collegamento è ricostruito sul server.

## Catalogo e supporto

Il catalogo contiene le 45 serie pubblicate da 4.10 a 26.10, inclusa la particolare
6.06 LTS. Le point release appartengono alla stessa serie: per esempio 24.04.1
non è una seconda opzione. Gli identificativi sono stringhe canoniche (4.10,
9.10, 10.04, 24.04), non numeri in virgola mobile. L'ordine delle selezioni
è normalizzato cronologicamente.

La politica risiede nel catalogo SQLite; il modulo Rust lo legge e calcola lo
stato standard sulla base della data UTC. La data `standard_support_ends_on`
è esclusiva: dal giorno indicato, la serie è precedente. Dove è specificato
soltanto il mese di fine supporto, assumiamo provvisoriamente il primo giorno
del mese successivo come data esclusiva, da aggiornare quando verrà pubblicato
il giorno esatto. Per le vecchie LTS con scadenze desktop/server differenti,
si usa la scadenza desktop. Per 22.04 e 24.04 usiamo la tabella Canonical ESM
che indica maggio, anziché giugno indicato nell'elenco del Release Team.

Al 6 dicembre 2026 sono nel supporto standard 22.04 LTS, 24.04 LTS,
26.04 LTS e 26.10. Ubuntu 25.10 è fuori supporto dal 9 luglio 2026.
Il supporto esteso (Ubuntu Pro, ESM o Legacy) **non** conta come supporto standard
in questa classificazione: non tracciamo le sottoscrizioni né le scadenze estese.
"Precedente" non significa necessariamente che non esistano aggiornamenti di
sicurezza tramite servizi estesi; non usare la dicitura EOL per tutte le release
precedenti.

Il modulo distingue quattro condizioni per le future viste:

- `Unspecified`: nessuna versione indicata; non presumiamo una verifica.
- `StandardOnly`: tutte le serie selezionate in supporto standard.
- `Mixed`: alcune in supporto standard, altre precedenti.
- `PreviousOnly`: versioni indicate, nessuna in supporto standard.

Questa classificazione è derivata e non fa parte delle revisioni.
Le versioni già selezionate restano inalterate al termine del supporto. Quando
viene pubblicata una nuova serie, aggiungerla con una successiva migrazione SQL;
fare lo stesso per eventuali correzioni alle date; non riscrivere la migrazione
già applicata e non rimuovere vecchie serie. Non occorrono servizi remoti al
runtime. La tabella riguarda Ubuntu, non rappresenta il diverso ciclo di
supporto di ogni flavor o pacchetto.

Fonti (consultate il 6 dicembre 2026):

- [Ubuntu project — List of releases](https://ubuntu.com/project/docs/release-team/list-of-releases/)
- [Canonical — Ubuntu security maintenance schedule](https://ubuntu.com/security/esm)
- [Ubuntu project — Bug responses / End of Life](https://ubuntu.com/project/docs/contributors/bug-triage/bug-responses/)
- [Annuncio EOL Ubuntu 25.10](https://lists.ubuntu.com/archives/ubuntu-security-announce/2026-July/010877.html)
- [Annuncio EOL Ubuntu 4.10](https://ubuntu.com/blog/ubuntu-4-10-end-of-support-cycle)

## Validazione del forum

Il nuovo modulo usa il crate `url`, già presente tra le dipendenze indirette del
progetto, come parser. Accetta questi due formati (anche con i parametri invertiti):

- `https://forum.ubuntu-it.org/viewtopic.php?t=641900`
- `https://forum.ubuntu-it.org/viewtopic.php?f=46&t=620826`

Il campo è facoltativo. Gli spazi ASCII soltanto all'inizio o alla fine vengono
rimossi. Si accettano HTTPS, host esatto, percorso esatto e un solo parametro
`t` intero positivo rappresentabile come i64, più `f` facoltativo, intero positivo
e univoco. Zeri iniziali vengono normalizzati. Per evitare input ambigui,
rifiutiamo credenziali, porte esplicite (anche 443), fragment, caratteri di
controllo, percent-encoding, altri parametri e percorsi normalizzati dal parser.
Questi controlli non certificano l'esistenza del topic o la sua appartenenza
alla sezione Documentazione. Il parametro f viene scartato; non si effettua
alcuna connessione al forum.

## Modulo Rust

`src/page_metadata.rs` introduce:

- `UbuntuRelease` e `load_catalog()`, che leggono il catalogo e calcolano il
  supporto sulla base della data corrente.
- `PageMetadata`, che contiene un insieme normalizzato delle versioni
  selezionate e l'ID facoltativo della discussione.
- `PageMetadata::from_input()`, che valida le selezioni e il link;
  `PartialEq/Eq` confrontano soltanto i valori editoriali, quindi non rilevano
  differenze dovute all'ordine, a duplicati, al parametro f o al passare del tempo.
- `GuideSupport`, che classifica le selezioni per la futura interfaccia.

Il modulo è compilato insieme al progetto e contiene test Rust; l'attributo
temporaneo `#[allow(dead_code)]` in main.rs verrà tolto quando il modulo sarà
richiamato dalle route.

## Invarianti per Step 2

Le associazioni di una revisione non devono essere ricalcolate a partire dallo
stato corrente. Ogni nuova revisione dovrà copiarne le selezioni e il topic dalla
pagina nella stessa transazione della scrittura. Un salvataggio di soli metadati
dovrà incrementare la revisione; il salvataggio identico dovrà liberare il lock
senza crearne una nuova. Le letture storiche useranno sempre lo snapshot,
il ripristino ne copierà i valori nello stato corrente e il diff mostrerà
le differenze editoriali. Le operazioni che modificano questi valori dovranno
essere integrate nei flussi autorizzati esistenti, non in endpoint separati.

## Collaudo

Con il server fermo, verificare di essere su `refactor/page-metadata` e che
`.env` punti a `DATABASE_URL=sqlite://wiki-metadata.db`.
Conservare una copia di sicurezza di quel database prima di applicare la
migrazione. Non usare wiki.db.

    cargo check --locked
    cargo test --locked
    cargo run --locked

L'avvio esegue la migrazione; non è richiesto SQLx CLI. Per controllare il
risultato con SQLite:

    sqlite3 wiki-metadata.db ".tables"
    sqlite3 wiki-metadata.db "SELECT COUNT(*) FROM ubuntu_releases;"
    sqlite3 wiki-metadata.db "SELECT version FROM ubuntu_releases WHERE released_on <= CURRENT_DATE AND CURRENT_DATE < standard_support_ends_on ORDER BY released_on;"
    sqlite3 wiki-metadata.db "SELECT COUNT(*) FROM page_ubuntu_releases;"
    sqlite3 wiki-metadata.db "SELECT COUNT(*) FROM page_revision_ubuntu_releases;"
    sqlite3 wiki-metadata.db "PRAGMA foreign_key_check;"

Le associazioni devono essere vuote in Step 1. Il catalogo deve contenere 45
righe e il controllo delle chiavi esterne non deve restituire righe. La lista
delle release standard è dinamica. Le pagine preesistenti e lo storico devono
continuare a funzionare esattamente come prima.

I test automatici del modulo coprono le migrazioni su database vuoto, i vincoli,
l'indipendenza delle associazioni storiche, la normalizzazione, gli input ostili,
le date di transizione e la classificazione del supporto.
