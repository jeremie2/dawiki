//! Extract references from the final sanitized HTML, not from Markdown source.
//! Only the portable local URL namespace managed by DaWiki is indexed.

use std::{
    borrow::Cow,
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use crate::{
    attachments::MediaReference,
    html_sanitizer::page_html_cleaner,
    media_storage::media_type,
};

/// Decode one path segment exactly once, like the HTTP Path extractor.
/// The resolver accepts only numeric IDs and ASCII image filenames.
fn decode_segment(segment: &str) -> Option<String> {
    let mut bytes = segment.bytes();
    let mut decoded = Vec::with_capacity(segment.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)? as u8;
            let low = char::from(bytes.next()?).to_digit(16)? as u8;
            decoded.push(high * 16 + low);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

fn parse_reference(value: &str) -> Option<MediaReference> {
    let value = value.trim();
    // Never equate an external host's /~media/... with a local attachment.
    // The editor and the attachment page always produce root-relative URLs.
    if !value.starts_with('/') || value.starts_with("//") || value.starts_with("/\\")
        || value.contains(['\t', '\n', '\r'])
    {
        return None;
    }
    let base = url::Url::parse("https://dawiki.invalid/").expect("constant URL");
    let resolved = base.join(value).ok()?;
    if resolved.origin() != base.origin() {
        return None;
    }
    let (id, name) = resolved.path().strip_prefix("/~media/")?.split_once('/')?;
    let attachment_id = decode_segment(id)?.parse::<i64>().ok()?;
    let file_name = decode_segment(name)?;
    if attachment_id <= 0 || media_type(&file_name).is_none() {
        return None;
    }
    Some(MediaReference { attachment_id, file_name })
}

/// Collect real image src and direct file href attributes, including HTML
/// character references. Parse the sanitized fragment with the same HTML5
/// parser already used by the renderer. The callback never changes an
/// attribute; the second cleaned document is discarded, not published.
pub fn extract(sanitized_html: &str) -> Vec<MediaReference> {
    let targets = Arc::new(Mutex::new(BTreeSet::new()));
    let collected = Arc::clone(&targets);
    {
        let mut cleaner = page_html_cleaner();
        cleaner.attribute_filter(move |element, attribute, value| {
            if matches!((element, attribute), ("img", "src") | ("a", "href")) {
                if let Some(target) = parse_reference(value) {
                    collected.lock().expect("reference collector")
                        .insert((target.attachment_id, target.file_name));
                }
            }
            Some(Cow::Borrowed(value))
        });
        let _ = cleaner.clean(sanitized_html);
    }
    let targets = targets.lock().expect("reference collector");
    targets.iter().map(|(id, name)| MediaReference {
        attachment_id: *id,
        file_name: name.clone(),
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::render_markdown;

    fn references(markdown: &str) -> Vec<(i64, String)> {
        extract(&render_markdown(markdown).unwrap().html)
            .into_iter().map(|r| (r.attachment_id, r.file_name)).collect()
    }

    #[test]
    fn only_real_rendered_attributes_are_indexed_and_duplicates_are_removed() {
        let md = r#"
![Uno](/~media/1/Uno.png)

<div align="center">
  <IMG SRC='/~media/1/Uno.png?cache=1&amp;x=2' width="400">
  <img src="/~media/2/Due.jpg#fragment">
  <a href="/~media/3/Tre.webp">File</a>
  <img src="/~media/4/%46our.gif">
</div>

[Link diretto](/~media/3/Tre.webp)

<details><summary>Test</summary><img src="/~media/5/cinque.jpeg"></details>

```html
<img src="/~media/6/code.png">
```

`<img src="/~media/7/inline.png">`

<!-- <img src="/~media/8/comment.png"> -->
<script><img src="/~media/9/script.png"></script>
<span title="/~media/10/title.png">Test</span>
"#;
        assert_eq!(references(md), vec![
            (1, "Uno.png".to_owned()), (2, "Due.jpg".to_owned()),
            (3, "Tre.webp".to_owned()), (4, "Four.gif".to_owned()), (5, "cinque.jpeg".to_owned()),
        ]);
    }

    #[test]
    fn ignores_external_urls_invalid_targets_and_non_attribute_text() {
        let md = r#"
![External](https://other.invalid/~media/1/x.png)
![Protocol](//other.invalid/~media/2/x.png)
![Zero](/~media/0/x.png)
![Overflow](/~media/999999999999999999999/x.png)
![Invalid](/~media/3/a%2Fb.png)
![Double](/~media/4/%252e.png)
![Unsupported](/~media/5/x.svg)
![Extra](/~media/6/folder/x.gif)
![Missing](/~media/999/missing.png)
![Encoded](/~media/%31/my%2Epng)
![Relative](~media/7/x.png)
"#;
        assert_eq!(references(md), vec![(1, "my.png".to_owned()), (999, "missing.png".to_owned())]);
        assert!(parse_reference("/\\other.invalid/~media/3/x.png").is_none());
    }
}
