# Metadati di pagina — refactoring completo

Il primo step ha definito il modello dati e le regole di validazione.
Il secondo integra i metadati nella creazione, modifica, lettura e nel ciclo
delle revisioni. Il terzo aggiunge i controlli nell'editor di creazione e
modifica. Il quarto presenta i metadati nella pagina pubblicata e raggruppa
titolo e breadcrumb. Una migrazione aggiuntiva dello Step 4 completa il
catalogo con le scadenze Pro/ESM. Il quinto rimuove i tag UBU e FORUM
da entrambi i parser, conservando IND. Il sesto consolida i test e la
documentazione. La vista storica e il diff mostrano le informazioni
strutturate dei rispettivi snapshot.

## Schema

| Tabella | Nuovi dati o funzione |
| --- | --- |
| `pages` | Colonna facoltativa `forum_topic_id` |
| `page_revisions` | Colonna facoltativa `forum_topic_id`, appartenente allo snapshot |
| `ubuntu_releases` | Catalogo di serie Ubuntu: versione, flag LTS, data di pubblicazione e scadenze del supporto standard e Pro/ESM |
| `page_ubuntu_releases` | Associazioni fra una pagina e le serie con cui è verificata |
| `page_revision_ubuntu_releases` | Associazioni indipendenti per ogni revisione, identificate da `page_revisions.id` |

Le migrazioni non modificano quelle già applicate. Le pagine e revisioni
esistenti mantengono Markdown, titolo, data, commenti e autore. Lo Step 1
inizializza i campi forum a NULL e le associazioni come vuote; la migrazione
Pro/ESM aggiorna soltanto il catalogo e conserva le associazioni già presenti.
I lock restano invariati.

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
Il supporto esteso **non** conta come supporto standard. Il catalogo contiene
anche `pro_support_ends_on` (esclusiva, NULL per serie senza ESM). Per le date
pubblicate solo come mese vale la stessa convenzione già usata per il supporto
standard. Non tracciamo sottoscrizioni né il componente aggiuntivo Legacy: una
serie coperta soltanto da Legacy è considerata obsoleta ai fini editoriali.
"Precedente" non significa necessariamente che non esistano aggiornamenti di
sicurezza tramite servizi estesi; non usare la dicitura EOL per tutte le release
precedenti.

Il modulo distingue quattro condizioni per la vista pubblica:

- `Unspecified`: nessuna versione indicata; non presumiamo una verifica.
- `Standard`: almeno una serie in supporto standard; si mostrano solo queste.
- `Pro`: nessuna standard ma almeno una in Pro/ESM; si mostrano solo queste.
- `Obsolete`: nessuna versione in standard o Pro/ESM; avviso senza elenco.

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
- `GuideSupport`, che classifica le selezioni per la barra pubblica.
- `EditorMetadata`, che raggruppa il catalogo per supporto standard e
  versioni precedenti e conserva le selezioni e il link canonico.

Il modulo è richiamato dalle route di lettura e scrittura; la classificazione
del supporto è calcolata durante la lettura, non persistita.

## Contratto JSON e compatibilità

Le route di creazione e modifica accettano il campo facoltativo `metadata`,
oltre ai campi già esistenti. Ad esempio, un JSON di creazione:

```json
{
  "path": "Hardware/Video",
  "markdown": "# Guida",
  "comment": "Verificata su Ubuntu",
  "metadata": {
    "versions": ["24.04", "26.04"],
    "forum_url": "https://forum.ubuntu-it.org/viewtopic.php?t=620826"
  }
}
```

- Se `metadata` è omesso (o NULL nel JSON), una creazione parte senza metadati;
  una modifica conserva quelli correnti. Resta così compatibile con i client
  precedenti senza perdere informazioni.
- Se l'oggetto è presente, **entrambi** i campi sono obbligatori e sostituiscono
  l'insieme precedente. `{"versions":[],"forum_url":""}` rimuove tutto.
- `MetadataInput::validate()` consulta il catalogo e normalizza i valori;
  un input errato annulla la transazione.
- I campi non previsti dentro `metadata` vengono rifiutati. Lo stato del
  supporto, l'ID forum e l'autore non sono decisi dal client.

Il form dello Step 3 invia sempre questo oggetto, anche quando entrambi
i valori sono vuoti.
Non modificare direttamente le associazioni in SQLite: il normale processo
di salvataggio è l'unico che mantiene pagina e storico sincronizzati.

## Pannello nell'editor

Il pannello dei metadati (nome accessibile «Informazioni sulla guida») è
disponibile nella creazione e modifica:

- Le release in supporto standard sono immediatamente visibili, le precedenti
  sono in un elenco espandibile con il numero delle selezioni. Entrambi i gruppi
  sono ordinati dalla release più recente e distinguono le LTS.
- Le versioni già selezionate sono preselezionate anche se sono diventate
  precedenti. La chiusura dell'elenco non ne modifica i valori.
- Il campo facoltativo del forum è precompilato con l'URL canonico. Il browser
  controlla la sintassi URL e il server applica tutte le regole del modulo Rust.
  Gli errori di validazione dei metadati restituiscono HTTP 400 con il messaggio
  testuale, visualizzato dall'editor.
- Nella modifica testo, revisione, metadati e catalogo vengono letti nella
  stessa transazione. Il GET non acquisisce il lock e non è memorizzabile in cache.
- Le interazioni con i metadati contribuiscono al rinnovo del lock; senza lock
  valido le caselle sono disabilitate e il link è in sola lettura. Scadenza,
  errore di salvataggio e riacquisizione non azzerano le selezioni o il link.
  Annulla richiede la conferma anche se sono cambiati soltanto i metadati.
- Non si duplicano scadenze o regole di supporto in JavaScript. I gruppi sono
  calcolati al caricamento dell'editor; la normalizzazione resta sul server.

Dallo Step 5 i tag UBU/FORUM non sono più interpretati dal parser Rust o
dall’anteprima JavaScript e i pulsanti dedicati sono stati rimossi. Le pagine
e le revisioni esistenti non sono convertite automaticamente: adeguare
manualmente le pagine di prova. IND resta operativo in un paragrafo autonomo
(vedi [parser Markdown](markdown.md)).

## Barra nella pagina pubblicata

Titolo e breadcrumb sono raggruppati a sinistra, Azioni a destra. Tra questo
gruppo e il contenuto appare una barra solo se esiste almeno un metadato.
Con il solo forum viene mostrato soltanto il collegamento di segnalazione;
con le sole versioni viene mostrata soltanto l'indicazione delle versioni.
Si mostrano solo le versioni del gruppo migliore disponibile (standard, poi
Pro/ESM), in ordine cronologico. Se tutte le serie sono obsolete si mostra
solo l'avviso. La barra ordinaria è responsive e usa uno sfondo discreto
diverso nei due temi; anche gli avvisi Pro (arancione) e obsolete (rosso)
usano la palette prevista per ciascun tema.
Il link di invito porta all'editor per chi può modificare la pagina, altrimenti
a /Partecipa. Non modifica l'HTML Markdown, la TOC o i permessi.

La route legge il catalogo nella stessa transazione di pagina e metadati,
solo se sono selezionate versioni; usa la classificazione già esistente.
La vista storica conserva il proprio riquadro con i valori dello snapshot.
Il sorgente e le altre viste non ereditano la barra.


## Scritture e snapshot

`src/revision_store.rs` contiene le funzioni comuni `append_revision()` e
`update_snapshot()`. Non aprono o confermano transazioni: il chiamante è
responsabile dei controlli, della prima scrittura e del commit.

1. Creazione: si inserisce la pagina, si validano e scrivono eventuali metadati,
   poi `append_revision()` crea la revisione iniziale.
2. Modifica: `consume_for_save()` è la prima scrittura, verifica il lock, la
   revisione di partenza e i permessi. Solo dopo si validano i metadati.
3. Ripristino: `RESTORE_GUARD_SQL` autorizza la scrittura con un UPDATE che
   non cambia valori; controlla id, percorso, revisione corrente, esistenza
   della revisione richiesta, ruolo presente nel DB e assenza di lock attivi.
4. `update_snapshot()` confronta titolo, Markdown e metadati normalizzati.
   Se sono identici non aggiorna la data e non crea una revisione;
   un salvataggio identico consuma comunque il suo lock. Se differiscono,
   aggiorna lo stato corrente e chiama `append_revision()`.
5. `append_revision()` copia il topic insieme a titolo e Markdown, ottiene
   l'id della nuova revisione con RETURNING e copia le associazioni Ubuntu
   usando quell'id (non il numero di revisione relativo alla pagina).

Tutte le scritture fanno parte della stessa transazione. Un errore dopo il
consumo del lock annulla anche il consumo. Una modifica dei soli metadati
produce una revisione, ma un cambio nell'ordine delle stesse versioni non lo fa.

`load_current()` e `load_revision()` caricano l'insieme selezionato e il topic
con una LEFT JOIN: anche una pagina senza versioni restituisce i suoi dati.
Le viste di pagina, revisione e confronto leggono testo e informazioni nella
medesima transazione di lettura. Le revisioni storiche non recuperano le
associazioni dalla pagina corrente. Il diff indica separatamente gli eventuali
cambi di versioni e discussione, anche se il Markdown non è cambiato.
Il ripristino usa gli identificativi già persistiti, senza rifiutare release
che abbiano nel frattempo terminato il supporto.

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

Il catalogo iniziale contiene 45 righe e il controllo delle chiavi esterne
non deve restituire righe. Le associazioni possono ora contenere dati. La lista
delle release standard è dinamica. Le pagine preesistenti e lo storico devono
continuare a funzionare esattamente come prima.

I test automatici del modulo coprono le migrazioni su database vuoto, i vincoli,
l'indipendenza delle associazioni storiche, la normalizzazione, gli input ostili,
le date di transizione e la classificazione del supporto.


I nuovi test in `src/routes/metadata_tests.rs` invocano i veri handler Rust
con un database SQLite in memoria, sessioni di prova, lock e template Tera.
Non toccano `wiki-metadata.db`. Per eseguirli separatamente:

    cargo test --locked metadata_tests

Verificano creazione con metadati, modifica senza cambiare Markdown,
normalizzazione, diff e lettura storica, ripristino di soli metadati,
salvataggi senza cambiamenti, compatibilità con i client precedenti,
rimozione esplicita, permessi, lock e rollback dopo un errore di scrittura.
I test dello Step 3 controllano anche il raggruppamento al termine del supporto,
il rendering del form, la preselezione delle release precedenti, l'URL canonico,
la mancata acquisizione del lock al GET e gli errori HTTP 400.

Per i test JavaScript (senza dipendenze npm):

    node tests/editor_metadata_ui.cjs
    node tests/edit_lock_ui.cjs

Verificano selezioni, riepilogo, invio JSON, rimozione, annullamento, errori,
scadenza e riacquisizione del lock. Nel browser provare una pagina nuova,
modificare i soli metadati, selezionare una versione precedente, chiudere
l'elenco e salvare; riaprire per controllare la preselezione. Provare un link
forum non valido, eliminare entrambi i valori e verificare storico e diff.
Con due sessioni, provare la scadenza e la riacquisizione del lock senza perdere
i dati ancora visibili.

Per lo Step 4, il test `published_metadata_bar_is_optional_and_reflects_current_support`
verifica i casi di pubblicazione (inclusi standard, Pro e obsolete), il cambio di supporto senza nuove
revisioni, la posizione della barra e la sua assenza nel sorgente e nello
storico. Verificare inoltre la resa in entrambi i temi, un breadcrumb lungo,
il menu Azioni e la TOC su schermi larghi e stretti.


### Collaudo finale dello Step 6

Il nuovo test `tests/metadata_migrations.py` usa soltanto la libreria
standard di Python 3 e database SQLite in memoria. Esegue i file SQL reali
su schema vuoto e su schema precedente popolato; verifica la conservazione
di pagine, revisioni, utenti, sessioni e blocchi, la migrazione Pro/ESM,
i vincoli e l'integrità. Non avvia Rust, non simula il registro delle
migrazioni SQLx e non modifica file di database locali.

    python3 tests/metadata_migrations.py
    node tests/wiki_index_ui.cjs

La checklist pre-merge completa, inclusi i test Rust da eseguire
sulla macchina di sviluppo, è in [collaudo_metadati.md](collaudo_metadati.md).
