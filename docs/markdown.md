# Il parser Markdown lato server

Documentazione di `src/markdown.rs` — aggiornata allo Step 5 dei metadati, 7 dicembre 2026.

## 1. Obiettivi e architettura

Il Markdown è la fonte autorevole della pagina. L'editor JavaScript continua a produrre l'anteprima locale; il server, invece, genera autonomamente HTML e indice a partire dal Markdown grezzo. Non deve fidarsi dell'HTML del browser.

Il modulo non legge né scrive SQLite: le route lo chiamano durante la visualizzazione. Le colonne `html` e `toc_html` sono state eliminate; entrambi i risultati sono temporanei. Una cache sarà valutata con misurazioni.

## 2. Interfaccia pubblica

```rust
pub struct RenderedMarkdown {
    pub html: String,
    pub toc_html: String,
}

pub fn render_markdown(markdown: &str) -> Result<RenderedMarkdown, AppError>
```

`&str` è un riferimento a testo: non occorre trasferire la proprietà della stringa al parser. Il risultato contiene due stringhe possedute, utilizzabili indipendentemente dal testo di partenza. `html` contiene anche l'eventuale indice mobile, mentre `toc_html` contiene il solo elenco per la colonna laterale.

`Result` permette di propagare gli errori del sanificatore. Il parser non dipende più dalla data corrente: versioni Ubuntu e forum sono metadati separati, gestiti da [page_metadata](metadati.md).

## 3. Dal Markdown agli eventi

`pulldown-cmark` non obbliga a convertire immediatamente il Markdown in una stringa HTML. Produce un iteratore di eventi che descrivono la struttura del documento.

Per esempio, `**ciao**` in un paragrafo genera concettualmente:

```text
Start(Paragraph)
  Start(Strong)
    Text("ciao")
  End(Strong)
End(Paragraph)
```

Questa rappresentazione permette di distinguere un titolo da un testo normale o da un blocco di codice senza cercare sequenze di caratteri nell'HTML già prodotto.

In `render_markdown()` vengono abilitate le estensioni per tabelle, testo barrato e task list. `into_offset_iter()` associa a ogni evento un intervallo di byte del Markdown originale. `collect()` conserva gli eventi in un vettore, così da poterli percorrere più volte. Gli intervalli permettono di recuperare il testo originale con `&markdown[range.clone()]`.

### Allineamento delle tabelle

Le sintassi `:---`, `:---:` e `---:` controllano rispettivamente
l'allineamento sinistro, centrale e destro delle intestazioni e delle celle.
La colonna senza indicazione rimane allineata a sinistra come prima.

Il renderer lato server usa tre valori di `text-align` inline.
Ammonia permette esclusivamente questi tre valori completi su `th` e `td`;
non abilita gli stili CSS arbitrari. L'anteprima Marked usa gli attributi
HTML `align`, gestiti esplicitamente da `wiki.css` in entrambi i temi.
La correzione è inclusa nella versione 3 del renderer; per le pagine
già pregenerate rigenerare la cache (vedi [rendering_pregenerato.md](rendering_pregenerato.md)).

## 4. Riconoscimento dell'indice: `index_level()`

I soli tag speciali rimasti sono `[IND]`, `[IND-2]` e `[IND-3]`.
La funzione `index_level(source: &str) -> Option<u8>` analizza il testo originale
di un paragrafo. Ogni riga deve essere un tag indice valido; se una riga
contiene altro testo restituisce `None`. In un gruppo di tag consecutivi
sceglie il livello più profondo, senza allocare un vettore.

Il riconoscimento avviene soltanto all'inizio di un paragrafo Markdown:
i tag scritti in un blocco di codice, nel codice inline o insieme alla prosa
non vengono sostituiti. L'anteprima JavaScript usa la stessa regola in
`wikiParagraphIndexLevel()`.

### Rimozione dei tag UBU e FORUM

Dallo Step 5 i vecchi tag non generano più riquadri speciali, né nel server
né nell'anteprima. Sono normali contenuti Markdown (il browser può rendere
un URL come collegamento secondo le regole di Marked). Le revisioni e le pagine
esistenti non vengono riscritte automaticamente: per le pagine di prova,
rimuovere manualmente i vecchi tag dal corpo e compilare i campi dei metadati.

Se un vecchio tag è adiacente a IND nello stesso paragrafo, anche IND rimane
testo normale. Separare IND con una riga vuota oppure eliminare i tag dismessi
per riattivare l'indice. I riquadri dei metadati e le scadenze delle release
sono ora responsabilità esclusiva del modello dati e dei template.

## 5. L'indice: `Heading` e `toc()`

`Heading` conserva livello numerico e testo dell'intestazione. `toc()` riceve una slice (`&[Heading]`), cioè una vista sul vettore, senza acquisirne la proprietà.

Per `[IND-2]` seguito da `# Uno`, `## Due`, `# Tre`, l'HTML dell'indice prima della sanificazione è concettualmente:

```html
<ol>
  <li><a href="#heading-paragraph-0">Uno</a>
    <ol><li><a href="#heading-paragraph-1">Due</a></li></ol>
  </li>
  <li><a href="#heading-paragraph-2">Tre</a></li>
</ol>
```

Il vettore `levels` funziona come una pila: il suo ultimo elemento è il livello corrente. Se il nuovo titolo è più profondo si apre un elenco; se è meno profondo si chiudono gli elenchi necessari con `pop()`; a parità di livello si chiude il precedente `li`. Alla fine si chiudono tutti i livelli ancora aperti. Un salto da H1 a H3 apre un solo elenco annidato, non due elenchi artificiali.

`enumerate()` fornisce l'indice numerico usato negli anchor. `escape()` protegge le etichette. Se non ci sono titoli, si restituisce una stringa vuota. Gli `unwrap()` sulla pila si basano sull'invariante che il livello iniziale non viene mai rimosso durante il ciclo.

Gli identificatori sono posizionali, non derivati dal testo: inserire un titolo prima di un altro può cambiare il suo anchor. La compatibilità con i collegamenti esistenti e i casi di livelli irregolari meritano test ulteriori.

## 6. Il coordinatore: `render_markdown()`

### Passaggio A — Stabilire la profondità

Si percorrono gli eventi cercando i paragrafi che rappresentano un tag indice. `filter_map()` conserva solo i livelli riconosciuti, `max()` sceglie il maggiore e `unwrap_or(0)` indica assenza di indice. Se coesistono `[IND]` e `[IND-3]`, prevale il livello 3.

### Passaggio B — Raccogliere i titoli

Un primo ciclo crea un `Heading` vuoto per ogni intestazione entro la profondità scelta. Un secondo ciclo riempie le etichette con gli eventi `Text` e `Code` mentre `inside_heading` è vero. Le interruzioni di riga diventano spazi. Così un titolo `## Installare **Ubuntu**` produce l'etichetta `Installare Ubuntu`, senza markup di formattazione.

L'indice deve essere disponibile prima di renderizzare il tag, che può trovarsi all'inizio del documento: per questo non basta un unico passaggio in ordine di lettura. `toc(&headings)` costruisce ora l'elenco.

### Passaggio C — Trasformare gli eventi

Il ciclo `while` usa un indice `i` per poter saltare interi paragrafi. Quando incontra il tag indice valido, costruisce il riquadro HTML dell’indice e lo inserisce come `Event::Html`. Poi avanza fino alla fine del paragrafo, evitando che il testo originale venga renderizzato una seconda volta. `continue` riprende il ciclo dall'evento successivo.

Il flag `inserted_index` limita la sostituzione a un solo indice. Se il paragrafo produce un indice, viene consumato; altrimenti rimane nel flusso Markdown. L'indice viene inserito solo per il tag di profondità massima e se non è vuoto, dentro `details.toc-container.mobile-only-toc`.

Per ogni intestazione inclusa nell'indice si ricostruisce l'evento `Start(Tag::Heading)` conservando livello, classi e attributi, ma assegnando `heading-paragraph-N` come ID. Il contatore viene azzerato prima di questo passaggio, così coincide con quello dell'indice. Gli altri eventi vengono copiati con `clone()`.

### Passaggio D — Generare e sanificare

`html::push_html(&mut rendered, output.into_iter())` consuma il vettore degli eventi trasformati e scrive nella stringa HTML. `&mut` permette alla funzione di modificarla senza acquisirne la proprietà.

Infine `sanitize_page_html()` viene chiamata sia sul corpo sia sull'indice laterale. L'operatore `?` propaga un eventuale `AppError`. Solo se entrambe le operazioni riescono viene restituito `Ok(RenderedMarkdown { ... })`.

## 7. Escaping e sanificazione non sono la stessa cosa

`escape()` sostituisce `&`, `<`, `>`, virgolette doppie e apostrofi con entità HTML. L'ampersand viene sostituito per primo, evitando di alterare le entità create nei passaggi successivi.

Esempio: `A & B < C` diventa `A &amp; B &lt; C`.

L'escaping impedisce che dati inseriti nei frammenti HTML diventino markup. La sanificazione finale, delegata al modulo esistente `html_sanitizer.rs`, applica invece la politica di sicurezza all'HTML completo, compreso l'eventuale HTML grezzo del Markdown. Una misura non sostituisce l'altra.

## 8. I test

Il modulo `tests` è compilato solo con `#[cfg(test)]`. La funzione ausiliaria `render()` usa `unwrap()` per rendere un errore di rendering un fallimento del test, senza dipendere dalla data.

| Test | Verifica effettiva |
|---|---|
| `standard_markdown` | Presenza di `strong` per il grassetto |
| `index_and_heading_ids` | ID, details, inclusione H2 ed esclusione H3 |
| `code_is_not_a_tag` | Nessun indice generato dal codice |
| `retired_tags_are_plain_markdown` | Vecchi tag non trasformati; IND separato funzionante |
| `consecutive_index_tags_select_deepest` | Un indice con la profondità maggiore |
| `index_in_mixed_paragraph_remains_text` | IND non interpreta paragrafi misti |
| `index_levels_and_no_headings` | Le tre profondità e il caso senza titoli |
| `unsafe_html` | Assenza del tag script nell'output |
| `escaped_heading` | Assenza del tag script nell'indice |

```bash
cargo test markdown::tests
cargo test
node tests/wiki_index_ui.cjs
```

I test Rust e JavaScript sono verifiche mirate su frammenti dell'output, non una prova esaustiva di sicurezza, validità HTML o equivalenza con JavaScript.

## 9. Da approfondire e prossimi passi

- Confrontare anteprima JavaScript e rendering Rust su un insieme comune di documenti, inclusi tag ripetuti, link, titoli formattati, livelli saltati e paragrafi annidati.
- Rivedere la stabilità degli anchor; validazione di release e forum è nel modulo dei metadati.
- Verificare che la sanificazione preservi tutti gli elementi e attributi necessari, inclusi quelli delle estensioni Markdown.
- Il collegamento alle route e la rimozione delle colonne sono completati: vedere [Flusso delle pagine](pagine.md).
- Misurare parsing e sanificazione prima di introdurre una cache. Se si memorizzerà HTML, considerare anche l'invalidazione al cambio del parser. La barra dei metadati resta dinamica e separata dall’HTML in cache.

La separazione tra rendering, persistenza e interfaccia consente di affrontare questi interventi senza riscrivere il parser da zero.
