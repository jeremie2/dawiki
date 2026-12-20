# Allegati di altre pagine e archivio (ciclo di vita, step 3A e 3B)

La pagina `/~allegati/<percorso>` distingue:

- Immagini collegate alla pagina: tutti gli allegati attivi di proprietà della
  pagina, anche se non sono inseriti nel suo testo.
- Immagini di altre pagine: riferimenti alle immagini di un'altra pagina;
  il collegamento porta all'elenco allegati della proprietaria e, se
  l'immagine è attiva, direttamente alla sua scheda.
- Immagini scollegate: riferimenti a identità senza una pagina proprietaria.
  Il collegamento all'archivio e la provenienza sono visibili solo allo staff.
- Cestino: i file scartati della pagina, visibili come prima agli utenti con
  permesso di modifica. I file in eliminazione definitiva in sospeso
  restano riservati allo staff.

I riferimenti non risolvibili (ID inesistente, nome errato, immagine propria
inattiva) sono segnalati a parte. Le immagini altrui o scollegate inattive
restano nella loro sezione, contrassegnate come non disponibili.
Si usa l'indice dei riferimenti **della versione corrente**, verificando
entrambi i componenti dell'URL media (ID e nome). La vista JSON dell'editor
continua a contenere solo gli allegati attivi della pagina proprietaria.
La rinomina di una pagina aggiorna automaticamente la provenienza mostrata.

## Archivio staff

`/~archivio-allegati`, raggiungibile da Azioni → Archivio allegati, mostra
identità scollegate, pagina di origine, data di separazione, utilizzi correnti
e relativo cestino. Gli utenti staff/admin possono sostituire un file,
cestinarlo, ripristinare una copia o eliminarla definitivamente dal cestino.
Anche un'identità inattiva può essere riattivata caricando un file con lo
stesso nome. Ogni operazione è confermata, controlla ruolo, indice dei
riferimenti e stato corrente, e seleziona l'identità mediante ID (mai tramite
il solo nome). Il caricamento usa i medesimi limiti e controlli dello storage
degli allegati delle pagine. L'originale sostituito rimane nel cestino.
Le operazioni sull'archivio non creano revisioni di pagine altrui: non esiste
più una pagina proprietaria.
L'elenco principale mostra le immagini attive e le identità inattive
ancora referenziate da pagine correnti, così da rendere evidenti eventuali
immagini mancanti. Se l'indice è incompleto, mostra cautelativamente anche
le altre identità inattive. Con indice completo, le identità inattive
senza riferimenti non compaiono nell'elenco: restano nel database per
preservarne l'URL e le eventuali copie sono visibili e gestibili dal
cestino, con ID, provenienza e possibilità di caricare un nuovo file.
Le anteprime private delle versioni scartate scollegate sono riservate a staff
e amministratori; i file attivi continuano a essere serviti normalmente.

La migrazione 20261220010000 rende facoltativo `owner_page_id` solo in presenza
di provenienza e data di separazione, mantenendo identificativo, nome,
metadati, file fisico e allegati nel cestino. Due immagini scollegate possono
avere lo stesso nome, perché l'identificativo ne distingue l'URL.
I contatori AUTOINCREMENT sono conservati anche quando gli ID più alti erano
già stati eliminati. I vincoli sulle chiavi fisiche, gli ID stabili e le
eliminazioni in sospeso restano invariati. Nessun allegato esistente viene
scollegato durante la migrazione. Non cambia la versione del renderer e non
serve rigenerare una cache già completa.

## Eliminazione definitiva delle pagine

Azioni → **Elimina definitivamente pagina** è disponibile allo staff e agli
amministratori, anche per pagine non cestinate. La pagina iniziale
Documentazione è esclusa, come per la rinomina.

La conferma elenca le sottopagine (che non verranno eliminate), i redirect
verso la pagina (che verranno rimossi) e gli allegati di proprietà con gli
utilizzi nelle altre pagine, comprese quelle ancora nel cestino. Serve una
spunta esplicita di conferma. Un blocco di modifica attivo o un indice dei
riferimenti incompleto impedisce l'operazione.

GET legge una fotografia coerente degli effetti previsti. POST ricontrolla
ruolo, CSRF, identità, blocco e fotografia in una transazione SQLite
`BEGIN IMMEDIATE`. Se lo stato cambia, è necessario riaprire la conferma.

- Gli allegati attivi usati da altre pagine si scollegano dalla proprietaria,
  mantenendo ID, nome, URL e chiave fisica.
- Gli allegati attivi utilizzati solo dalla pagina eliminata o non utilizzati
  vengono spostati nel cestino dell'archivio. I file fisici non vengono rimossi.
- Le identità inattive, le copie già in cestino e le eliminazioni fisiche
  in sospeso sono conservate nell'archivio. Le copie in sospeso restano
  non recuperabili e possono essere completate dallo staff.
- Gli allegati di altre pagine non sono modificati.
- I redirect verso la pagina vengono eliminati. Le sottopagine e i redirect
  verso altre pagine rimangono invariati.
- Cronologia, metadati, riferimenti in uscita e blocchi della pagina eliminata
  vengono rimossi tramite le chiavi esterne esistenti.

Tutte queste modifiche al database sono atomiche. Non si elimina alcun file
fisico durante la cancellazione di una pagina. Per la cancellazione dei
singoli file dal cestino rimane la procedura a due fasi (marcatore
irreversibile persistente prima della rimozione fisica).

La migrazione 20261220020000 introduce `retired_page_ids`: conserva solo gli
ID delle pagine eliminate, non i loro contenuti o percorsi. Un trigger ne
impedisce il riutilizzo; i nuovi ID sono calcolati sopra il massimo delle
pagine esistenti e degli ID ritirati, sotto il blocco di scrittura SQLite.
La ricreazione dello stesso percorso non ripristina l'identità precedente
e non può rendere validi i vecchi moduli.

## Collaudo

Fare una copia del database e degli allegati prima di applicare la migrazione.

```bash
sqlx migrate run
cargo check --locked
cargo test --locked
python3 tests/attachment_archive_migrations.py
python3 tests/page_delete_migrations.py
cargo build --locked
# Fermare il server normale sulla porta 3000:
python3 tests/attachment_archive_http.py
python3 tests/page_delete_http.py
```

I test HTTP avviano un server e un database temporanei, senza toccare quelli
di sviluppo. Il nuovo test esercita la cancellazione reale, il rollback,
la protezione degli allegati e le operazioni dell'archivio.
