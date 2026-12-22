# Ricerca

Dal collegamento **Cerca** nell'intestazione si raggiunge `/~ricerca`.
La ricerca pubblica opera sulle pagine correnti, non cestinate; include quelle
protette in scrittura, ma non i redirect né le revisioni storiche.

- **Titolo o percorso**: cerca la frase letterale nel titolo attuale oppure
  nell'intero percorso della pagina.
- **Testo**: cerca la frase letterale nel Markdown attuale (non nell'HTML
  pregenerato, né nei metadati). Sono inclusi anche i collegamenti e il
  codice presenti nel sorgente.
- **Sottopagine**: inserendo ad esempio `Hardware/Video` vengono elencati tutti
  i discendenti, anche a più livelli, ma non la pagina stessa né percorsi
  come `Hardware/VideoCard`. Non occorre che esista la pagina madre.
  Il percorso viene normalizzato come per le pagine del wiki e il confronto
  distingue maiuscole e minuscole, come i percorsi canonici.

Il menu Azioni delle pagine attive contiene **Sottopagine**: apre la normale
ricerca con modalità e percorso già selezionati. Non introduce nuove macro.

I filtri Versione Ubuntu e Categoria possono essere applicati da soli
(lasciando vuoto il testo, in modalità Titolo o Testo) oppure insieme alla
ricerca. Se entrambi selezionati, devono essere soddisfatti entrambi. La
versione è quella esatta salvata nei metadati, anche se non più supportata;
la categoria è identificata dal suo ID corrente. Non si carica l'intero
elenco in assenza di qualunque criterio. Le categorie sono raggruppate e
le versioni provengono dal catalogo, organizzate per supporto attuale.

Per ora la ricerca testuale usa `instr(lower(...), lower(...))` di SQLite:
è letterale (anche % e _), non distingue maiuscole ASCII e non effettua
stemming, ricerca per singole parole o normalizzazione degli accenti.
Le lettere accentate vanno quindi scritte con la stessa capitalizzazione.
Non vengono creati indici full-text; se il volume delle pagine lo richiederà,
si potrà valutare un indice FTS in un passo successivo.

La route è GET, con parametri `q`, `mode` (title/text/subpages), `version`,
`category` (ID) e `page` (numero di pagina dei risultati, da 1). I criteri
sono conservati nei collegamenti di paginazione. L'ordinamento è per
percorso e vengono mostrati 50 risultati per volta, senza caricare HTML
o Markdown nei risultati. Nessuna nuova migrazione o dipendenza.

## Collaudo

```bash
python3 tests/search_sql.py
cargo test --locked
cargo build --locked
python3 tests/search_http.py
```

Il test HTTP usa un database e uno storage temporanei e richiede
che il server ordinario sulla porta 3000 sia fermo.
In Firefox verificare la ricerca con solo versione (anche precedente),
solo categoria, filtri combinati, percorsi con più livelli e la voce
Sottopagine dal menu Azioni. Verificare anche la resa in entrambi i temi.
