# Allegati di altre pagine e archivio (ciclo di vita, step 3A)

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
e relativo cestino. Per ora è un inventario in sola lettura.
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

## Passo successivo

La cancellazione definitiva delle pagine (anche senza passare dal cestino)
e le operazioni di modifica sull'archivio non sono abilitate in questo passo.
La cancellazione dovrà esaminare riferimenti e redirect con conferma esplicita,
sotto transazione, conservare le immagini condivise e cestinare quelle non
utilizzate da altre pagine. Le identità inattive e i file già scartati
dovranno essere conservati nell'archivio. Le sottopagine non verranno
cancellate implicitamente. L'operazione non dovrà mai consentire che un ID
di pagina riutilizzato renda valido un vecchio modulo o guardiano di modifica.

## Collaudo

Fare una copia del database e degli allegati prima di applicare la migrazione.

```bash
sqlx migrate run
cargo check --locked
cargo test --locked
python3 tests/attachment_archive_migrations.py
cargo build --locked
# Fermare il server normale sulla porta 3000:
python3 tests/attachment_archive_http.py
```

Il test HTTP avvia un server e un database temporanei. Simula lo
scollegamento esclusivamente nel database di test, senza toccare quello di
sviluppo, per verificare l'archivio prima dell'introduzione della
cancellazione delle pagine.
