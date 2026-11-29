# Il parser Markdown lato server

Documentazione di `src/markdown.rs` — prima implementazione, 27 novembre 2026.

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

`Result` permette di propagare gli errori del sanificatore. La funzione pubblica delega a `render_at(markdown, current_month())`: separare la data corrente dalla logica di rendering consente di riprodurre i risultati nei test.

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

In `render_at()` vengono abilitate le estensioni per tabelle, testo barrato e task list. `into_offset_iter()` associa a ogni evento un intervallo di byte del Markdown originale. `collect()` conserva gli eventi in un vettore, così da poterli percorrere più volte. Gli intervalli permettono di recuperare il testo originale con `&markdown[range.clone()]`.

## 4. Riconoscimento dei tag: `wiki_tag()`

```rust
enum WikiTag<'a> {
    Index(u8),
    Ubuntu(&'a str),
    Forum(&'a str),
}
```

L'enumerazione descrive tre tipi di tag, ciascuno con il dato necessario. Il lifetime `'a` indica che i riferimenti testuali non possono sopravvivere alla stringa da cui provengono. Non occorre allocare una nuova stringa per ogni tag riconosciuto.

La funzione restituisce `Option<WikiTag<'_>>`: `Some` indica un tag riconosciuto, `None` un testo che deve essere trattato normalmente.

- `trim()` elimina gli spazi esterni.
- `match` riconosce esattamente `[IND]`, `[IND-2]` e `[IND-3]`, associandoli ai livelli 1, 2 e 3.
- `strip_prefix` e `strip_suffix` verificano le parentesi quadre; `split_once` separa nome e argomento al primo carattere di spazio.
- L'operatore `?` su `Option` termina la funzione con `None` se un passaggio non riesce.
- L'argomento non può essere vuoto né contenere parentesi quadre o ritorni a capo. UBU e FORUM sono riconosciuti senza distinzione fra maiuscole e minuscole.

Esempio: `[UBU 24.04 26.04]` diventa `Some(WikiTag::Ubuntu("24.04 26.04"))`.

La funzione da sola non conosce il contesto Markdown: è `render_at()` a chiamare `wiki_tags()` soltanto all'inizio di un paragrafo. Un tag in un blocco di codice o in una frase non viene quindi sostituito.

### Tag consecutivi: `wiki_tags()`

CommonMark raggruppa righe consecutive in un unico paragrafo. Per esempio:

```text
[IND]
[FORUM https://forum.ubuntu-it.org/]
[UBU 26.04]
```

Non sono tre eventi di inizio paragrafo. Il parser usa l'intervallo di byte originale per recuperare le tre righe, prima che i ritorni a capo diventino spazi nella vista HTML.

```rust
fn wiki_tags(source: &str) -> Option<Vec<WikiTag<'_>>> {
    source.trim().lines().map(wiki_tag).collect()
}
```

`lines()` separa le righe; `map(wiki_tag)` produce un `Option` per ciascuna. `collect()` raccoglie i valori in un vettore solo se sono tutti `Some`:

```text
Some(Index(1)), Some(Forum(url)), Some(Ubuntu(versioni))
    -> Some([Index(1), Forum(url), Ubuntu(versioni)])
Some(Index(1)), None
    -> None
```

Una riga di prosa nello stesso paragrafo impedisce quindi la sostituzione dell'intero gruppo. L'ordine consigliato è IND, FORUM, UBU, ma non è imposto dal parser.

## 5. La data: `Month` e `current_month()`

`Month` contiene anno e mese come `u32`. `Clone` e `Copy` consentono di passare questo piccolo valore senza trasferimenti di proprietà problematici.

`SystemTime::now()` fornisce l'istante corrente. Si calcolano i giorni trascorsi dall'epoca Unix dividendo i secondi per 86400. Partendo dal 1970, il ciclo sottrae la durata dei mesi, tenendo conto degli anni bisestili, fino a individuare il mese corrente UTC. `unwrap_or_default()` usa una durata nulla in caso di errore (per esempio un orologio precedente all'epoca Unix).

Questa soluzione evita una dipendenza da una libreria di calendario. È sufficiente per la granularità mensile richiesta, ma non rappresenta una data locale né gestisce scadenze giornaliere.

## 6. Il riquadro Ubuntu: `ubuntu_box()`

La funzione riceve l'argomento del tag e la data di riferimento. Divide le versioni con `split_whitespace()`, le ordina con `sort_unstable()` e rimuove i duplicati con `dedup()`.

Per ciascuna versione, `split_once('.')` separa anno e mese; `parse::<u32>().ok()?` converte le parti numeriche, trasformando un errore in `None`. La ricostruzione con `format!` verifica il formato a due cifre. La regola ammette giugno e ottobre 2006 e aprile/ottobre dal 2007 al 2099. Per anni successivi al 2026 esclude date future rispetto a `now`.

Il costrutto `let Some((year, month)) = parsed else { ... };` consente di proseguire con i valori estratti oppure restituire immediatamente un riquadro di errore.

L'età è calcolata in mesi:

```text
(novembre 2026) - (aprile 2024)
= (2026 × 12 + 11) - (2024 × 12 + 4)
= 31 mesi
```

La regola considera LTS le versioni di aprile degli anni pari; usa 60 mesi di supporto standard per LTS, 9 per le altre e 120 per Ubuntu Pro LTS. Le soglie sono inclusive.

Con data di riferimento novembre 2026:

| Tag | Classe risultante |
|---|---|
| `[UBU 24.04]` | `alert-active` |
| `[UBU 20.04]` | `alert-pro` |
| `[UBU 14.04]` | `alert-obsolete` |
| `[UBU 99.99]` | `alert-error` |

Se almeno una versione è attiva, il riquadro mostra soltanto le attive; altrimenti mostra le versioni Pro, se presenti, oppure l'avviso di obsolescenza. Una versione non valida interrompe l'intera elaborazione. Le classi CSS determinano l'aspetto, non il parser.

**Limiti:** è una regola euristica, non un catalogo ufficiale delle release. Ad esempio non riconosce 04.10 e 05.04, considera 06.06 non LTS e ammette date future entro il 2026. Le scadenze reali possono differire dalle soglie mensili. La somma `2000 + y` andrebbe inoltre protetta da overflow per input numerici estremi. Sono punti da rivedere prima della pubblicazione.

## 7. Il riquadro Forum: `forum_box()`

Se l'argomento inizia con `www.`, viene aggiunto `https://`. Sono ammessi soltanto prefissi `http://` e `https://`; vengono rifiutati spazi, caratteri di controllo, virgolette e parentesi angolari. La parte dopo `://` non può essere vuota o iniziare con `/`.

```text
[FORUM https://forum.ubuntu-it.org/]
→ <div class="link-forum-box">Problemi nella pagina? Segnala
  <a href="https://forum.ubuntu-it.org/">qui</a>.</div>
```

Un valore non valido produce `alert-error`. L'indirizzo viene passato a `escape()` prima di inserirlo nell'attributo HTML.

**Limite:** non è un vero parser URL e non verifica il dominio del forum. Anche un altro dominio HTTP(S) può superare il controllo. Il messaggio di errore parla del forum, ma il controllo effettivo è più generico.

## 8. L'indice: `Heading` e `toc()`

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

## 9. Il coordinatore: `render_at()`

### Passaggio A — Stabilire la profondità

Si percorrono gli eventi cercando i paragrafi che rappresentano un tag indice. `filter_map()` conserva solo i livelli riconosciuti, `max()` sceglie il maggiore e `unwrap_or(0)` indica assenza di indice. Se coesistono `[IND]` e `[IND-3]`, prevale il livello 3.

### Passaggio B — Raccogliere i titoli

Un primo ciclo crea un `Heading` vuoto per ogni intestazione entro la profondità scelta. Un secondo ciclo riempie le etichette con gli eventi `Text` e `Code` mentre `inside_heading` è vero. Le interruzioni di riga diventano spazi. Così un titolo `## Installare **Ubuntu**` produce l'etichetta `Installare Ubuntu`, senza markup di formattazione.

L'indice deve essere disponibile prima di renderizzare il tag, che può trovarsi all'inizio del documento: per questo non basta un unico passaggio in ordine di lettura. `toc(&headings)` costruisce ora l'elenco.

### Passaggio C — Trasformare gli eventi

Il ciclo `while` usa un indice `i` per poter saltare interi paragrafi. Quando incontra un tag valido, costruisce il riquadro HTML corrispondente e lo inserisce come `Event::Html`. Poi avanza fino alla fine del paragrafo, evitando che il testo originale venga renderizzato una seconda volta. `continue` riprende il ciclo dall'evento successivo.

I tre flag `inserted_index`, `inserted_ubuntu` e `inserted_forum` limitano le sostituzioni a una per tipo. Se il gruppo produce almeno un riquadro, l’intero paragrafo viene consumato; altrimenti rimane nel flusso Markdown. L'indice viene inserito solo per il tag di profondità massima e se non è vuoto, dentro `details.toc-container.mobile-only-toc`.

Per ogni intestazione inclusa nell'indice si ricostruisce l'evento `Start(Tag::Heading)` conservando livello, classi e attributi, ma assegnando `heading-paragraph-N` come ID. Il contatore viene azzerato prima di questo passaggio, così coincide con quello dell'indice. Gli altri eventi vengono copiati con `clone()`.

### Passaggio D — Generare e sanificare

`html::push_html(&mut rendered, output.into_iter())` consuma il vettore degli eventi trasformati e scrive nella stringa HTML. `&mut` permette alla funzione di modificarla senza acquisirne la proprietà.

Infine `sanitize_page_html()` viene chiamata sia sul corpo sia sull'indice laterale. L'operatore `?` propaga un eventuale `AppError`. Solo se entrambe le operazioni riescono viene restituito `Ok(RenderedMarkdown { ... })`.

## 10. Escaping e sanificazione non sono la stessa cosa

`escape()` sostituisce `&`, `<`, `>`, virgolette doppie e apostrofi con entità HTML. L'ampersand viene sostituito per primo, evitando di alterare le entità create nei passaggi successivi.

Esempio: `A & B < C` diventa `A &amp; B &lt; C`.

L'escaping impedisce che dati inseriti nei frammenti HTML diventino markup. La sanificazione finale, delegata al modulo esistente `html_sanitizer.rs`, applica invece la politica di sicurezza all'HTML completo, compreso l'eventuale HTML grezzo del Markdown. Una misura non sostituisce l'altra.

## 11. I test

Il modulo `tests` è compilato solo con `#[cfg(test)]`. La funzione ausiliaria `render()` usa novembre 2026 e `unwrap()` per rendere un errore di rendering un fallimento del test.

| Test | Verifica effettiva |
|---|---|
| `standard_markdown` | Presenza di `strong` per il grassetto |
| `index_and_heading_ids` | ID, details, inclusione H2 ed esclusione H3 |
| `code_is_not_a_tag` | Nessun indice o riquadro generato dal codice |
| `ubuntu_statuses` | Le quattro classi di stato con data fissa |
| `forum_link` | Presenza del riquadro per un URL valido |
| `consecutive_wiki_tags` | Tre tag nello stesso paragrafo |
| `unsafe_html` | Assenza del tag script nell'output |
| `escaped_heading` | Assenza del tag script nell'indice |

```bash
cargo test markdown::tests
cargo test
```

I test sono stati superati nel collaudo locale dell'autore del progetto. Sono verifiche mirate su frammenti dell'output, non una prova esaustiva di sicurezza, validità HTML o equivalenza con JavaScript.

## 12. Da approfondire e prossimi passi

- Confrontare anteprima JavaScript e rendering Rust su un insieme comune di documenti, inclusi tag ripetuti, link, titoli formattati, livelli saltati e paragrafi annidati.
- Rivedere validazione e calendario delle versioni Ubuntu, URL del forum e stabilità degli anchor.
- Verificare che la sanificazione preservi tutti gli elementi e attributi necessari, inclusi quelli delle estensioni Markdown.
- Il collegamento alle route e la rimozione delle colonne sono completati: vedere [Flusso delle pagine](pagine.md).
- Misurare parsing e sanificazione prima di introdurre una cache. Se si memorizzerà HTML, considerare anche l'invalidazione al cambio del parser e al cambio dello stato di supporto Ubuntu, che può avvenire senza modifiche alla pagina.

La separazione tra rendering, persistenza e interfaccia consente di affrontare questi interventi senza riscrivere il parser da zero.
