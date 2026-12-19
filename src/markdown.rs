//! Server-side Markdown rendering and wiki-specific block tags.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};
use crate::{error::AppError, html_sanitizer::sanitize_page_html};

pub struct RenderedMarkdown {
    pub html: String,
    pub toc_html: String,
}

fn escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&#39;")
}

// Recognize only standalone index tags, in a paragraph made entirely of them.
// Consecutive index lines select the deepest level.
fn index_level(source: &str) -> Option<u8> {
    let mut max_level = 0;
    for line in source.trim().lines() {
        let level = match line.trim() {
            "[IND]" => 1,
            "[IND-2]" => 2,
            "[IND-3]" => 3,
            _ => return None,
        };
        max_level = max_level.max(level);
    }
    (max_level > 0).then_some(max_level)
}

struct Heading { level: u8, label: String }

// Build valid nested lists even when heading levels are skipped.
fn toc(headings: &[Heading]) -> String {
    if headings.is_empty() { return String::new(); }
    let mut out = String::from("<ol>");
    let mut levels = vec![headings[0].level];
    for (i, h) in headings.iter().enumerate() {
        if i > 0 {
            while levels.len() > 1 && h.level < *levels.last().unwrap() {
                out.push_str("</li></ol>"); levels.pop();
            }
            if h.level > *levels.last().unwrap() {
                out.push_str("<ol>"); levels.push(h.level);
            } else {
                out.push_str("</li>");
                *levels.last_mut().unwrap() = h.level;
            }
        }
        out.push_str(&format!(r##"<li><a href="#heading-paragraph-{i}">{}</a>"##, escape(&h.label)));
    }
    for _ in levels { out.push_str("</li></ol>"); }
    out
}

pub fn render_markdown(markdown: &str) -> Result<RenderedMarkdown, AppError> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events: Vec<_> = Parser::new_ext(markdown, options).into_offset_iter().collect();
    // Inspect original source ranges, before soft breaks become HTML whitespace.
    let max_level = events.iter().filter_map(|(event, range)| {
        if matches!(event, Event::Start(Tag::Paragraph)) {
            index_level(&markdown[range.clone()])
        } else { None }
    }).max().unwrap_or(0);
    let mut headings = Vec::new();
    let mut output = Vec::new();
    let mut i = 0;
    let mut inserted_index = false;
    // Collect heading labels before rendering the index placeholder.
    for (event, _) in &events {
        match event {
            Event::Start(Tag::Heading { level, .. }) if (*level as u8) <= max_level => headings.push(Heading { level: *level as u8, label: String::new() }),
            _ => {}
        }
    }
    let mut heading_index = 0;
    let mut inside_heading = false;
    for (event, _) in &events {
        match event {
            Event::Start(Tag::Heading { level, .. }) => inside_heading = (*level as u8) <= max_level,
            Event::End(TagEnd::Heading(_)) if inside_heading => { heading_index += 1; inside_heading = false; }
            Event::Text(t) | Event::Code(t) if inside_heading => headings[heading_index].label.push_str(t),
            Event::SoftBreak | Event::HardBreak if inside_heading => headings[heading_index].label.push(' '),
            _ => {}
        }
    }
    let toc_html = toc(&headings);
    heading_index = 0;
    while i < events.len() {
        let (event, range) = &events[i];
        if matches!(event, Event::Start(Tag::Paragraph)) {
            if !inserted_index && !toc_html.is_empty()
                && index_level(&markdown[range.clone()]) == Some(max_level)
            {
                inserted_index = true;
                let replacement = format!(r#"<details class="toc-container mobile-only-toc"><summary><strong>Indice</strong></summary>{toc_html}</details>"#);
                output.push(Event::Html(replacement.into()));
                i += 1;
                while i < events.len() && !matches!(&events[i].0, Event::End(TagEnd::Paragraph)) { i += 1; }
                i += 1;
                continue;
            }
        }
        if let Event::Start(Tag::Heading { level, classes, attrs, .. }) = event {
            if (*level as u8) <= max_level {
                output.push(Event::Start(Tag::Heading { level: *level, id: Some(format!("heading-paragraph-{heading_index}").into()), classes: classes.clone(), attrs: attrs.clone() }));
                heading_index += 1;
                i += 1;
                continue;
            }
        }
        output.push(event.clone());
        i += 1;
    }
    let mut rendered = String::new();
    html::push_html(&mut rendered, output.into_iter());
    Ok(RenderedMarkdown { html: sanitize_page_html(&rendered)?, toc_html: sanitize_page_html(&toc_html)? })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn render(s: &str) -> RenderedMarkdown { render_markdown(s).unwrap() }
    #[test]
    fn markdown_table_alignment_survives_sanitization() {
        let rendered = render("| Left | Center | Right | Default |\n| :--- | :---: | ---: | --- |\n| A | B | C | D |");
        for (alignment, heading, cell) in [("left", "Left", "A"), ("center", "Center", "B"), ("right", "Right", "C")] {
            assert!(rendered.html.contains(&format!(r#"<th style="text-align: {alignment}">{heading}</th>"#)), "{}", rendered.html);
            assert!(rendered.html.contains(&format!(r#"<td style="text-align: {alignment}">{cell}</td>"#)), "{}", rendered.html);
        }
        assert!(rendered.html.contains("<th>Default</th>"));
        assert!(rendered.html.contains("<td>D</td>"));
    }

    #[test] fn standard_markdown() { assert!(render("**ciao**").html.contains("<strong>ciao</strong>")); }
    #[test] fn index_and_heading_ids() {
        let r = render("[IND-2]\n\n# Uno\n\n## Due\n\n### Tre");
        assert!(r.html.contains("id=\"heading-paragraph-0\""));
        assert!(r.html.contains("<details"));
        assert!(r.toc_html.contains("Due"));
        assert!(!r.toc_html.contains("Tre"));
    }
    #[test] fn code_is_not_a_tag() {
        let r = render("```\n[IND]\n```\n\n# Uno\n\n`[IND-3]`");
        assert!(r.toc_html.is_empty());
        assert!(r.html.contains("[IND]") && r.html.contains("[IND-3]"));
    }
    #[test] fn retired_tags_are_plain_markdown() {
        let r = render("[UBU 24.04]\n[FORUM https://forum.ubuntu-it.org/viewtopic.php?t=1]\n\n[IND-2]\n\n# Uno\n\n## Due");
        assert!(r.html.contains("[UBU 24.04]"));
        assert!(r.html.contains("[FORUM https://forum.ubuntu-it.org/viewtopic.php?t=1]"));
        assert!(!r.html.contains("ubuntu-alert") && !r.html.contains("link-forum-box"));
        assert!(r.html.contains("<details") && r.toc_html.contains("Due"));
    }
    #[test] fn consecutive_index_tags_select_deepest() {
        let r = render("[IND]\n[IND-3]\n[IND-2]\n\n# Uno\n\n## Due\n\n### Tre");
        assert_eq!(r.html.matches("<details").count(), 1);
        assert!(r.toc_html.contains("Tre"));
        assert!(!r.html.contains("[IND"));
    }
    #[test] fn index_in_mixed_paragraph_remains_text() {
        for source in ["[UBU 24.04]\n[IND]", "Introduzione\n[IND]"] {
            let r = render(&format!("{source}\n\n# Uno"));
            assert!(r.toc_html.is_empty());
            assert!(r.html.contains("[IND]"));
        }
    }
    #[test] fn index_levels_and_no_headings() {
        for (tag, count) in [("[IND]", 1), ("[IND-2]", 2), ("[IND-3]", 3)] {
            let r = render(&format!("{tag}\n\n# Uno\n\n## Due\n\n### Tre"));
            assert_eq!(r.toc_html.matches("<a ").count(), count);
        }
        assert!(render("[IND]").toc_html.is_empty());
        assert!(render("[IND]").html.contains("[IND]"));
    }
    #[test]
    fn local_media_url_survives_html_and_markdown_rendering() {
        let url = "/~media/123/settings.png";
        let markdown = format!("![Screenshot]({url})\n\n<div align=\"center\">\n  <img src=\"{url}\" width=\"400\">\n</div>");
        let rendered = render(&markdown);
        assert_eq!(rendered.html.matches("src=\"/~media/123/settings.png\"").count(), 2);
        assert!(rendered.html.contains("align=\"center\""));
        assert!(rendered.html.contains("width=\"400\""));
        assert!(rendered.html.contains("alt=\"Screenshot\""));
    }
    #[test] fn unsafe_html() { assert!(!render("<script>alert(1)</script>").html.contains("<script")); }
    #[test] fn escaped_heading() { assert!(!render("[IND]\n\n# &lt;script&gt;").toc_html.contains("<script")); }
}
