//! Server-side Markdown rendering and wiki-specific block tags.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};
use crate::{error::AppError, html_sanitizer::sanitize_page_html};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct RenderedMarkdown {
    pub html: String,
    pub toc_html: String,
}

#[derive(Clone, Copy)]
struct Month { year: u32, month: u32 }

// UTC calendar month, without introducing a calendar dependency.
fn current_month() -> Month {
    let mut days = SystemTime::now().duration_since(UNIX_EPOCH)
        .unwrap_or_default().as_secs() / 86400;
    let mut year = 1970;
    loop {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let lengths = [31, if leap {29} else {28}, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        for (index, length) in lengths.into_iter().enumerate() {
            if days < length { return Month { year, month: index as u32 + 1 }; }
            days -= length;
        }
        year += 1;
    }
}

pub fn render_markdown(markdown: &str) -> Result<RenderedMarkdown, AppError> {
    render_at(markdown, current_month())
}

fn escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&#39;")
}

#[derive(Clone, Copy)]
enum WikiTag<'a> { Index(u8), Ubuntu(&'a str), Forum(&'a str) }

// Recognize one standalone tag line. The caller checks the Markdown context.
fn wiki_tag(source: &str) -> Option<WikiTag<'_>> {
    let s = source.trim();
    match s {
        "[IND]" => return Some(WikiTag::Index(1)),
        "[IND-2]" => return Some(WikiTag::Index(2)),
        "[IND-3]" => return Some(WikiTag::Index(3)),
        _ => {}
    }
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    let (name, value) = inner.split_once(char::is_whitespace)?;
    let value = value.trim();
    if value.is_empty() || value.contains(['[', ']','\n','\r']) { return None; }
    if name.eq_ignore_ascii_case("UBU") { Some(WikiTag::Ubuntu(value)) }
    else if name.eq_ignore_ascii_case("FORUM") { Some(WikiTag::Forum(value)) }
    else { None }
}

// Consecutive standalone tag lines form a single CommonMark paragraph.
// Collecting Option values returns None if any line is not a wiki tag.
fn wiki_tags(source: &str) -> Option<Vec<WikiTag<'_>>> {
    source.trim().lines().map(wiki_tag).collect()
}

fn ubuntu_box(value: &str, now: Month) -> String {
    let mut versions: Vec<_> = value.split_whitespace().collect();
    versions.sort_unstable();
    versions.dedup();
    let mut active = Vec::new();
    let mut pro = Vec::new();
    for v in versions {
        let parsed = v.split_once('.').and_then(|(y,m)| {
            let year = 2000 + y.parse::<u32>().ok()?;
            let month = m.parse::<u32>().ok()?;
            if format!("{:02}.{:02}", year-2000, month) != v { return None; }
            let valid = (year == 2006 && matches!(month, 6|10)) ||
                (year >= 2007 && year <= 2099 && matches!(month, 4|10));
            if !valid || (year > 2026 && (year,month) > (now.year,now.month)) { return None; }
            Some((year,month))
        });
        let Some((year, month)) = parsed else {
            return format!(r#"<div class="ubuntu-alert alert-error">🛑 <strong>Errore nel tag UBU:</strong> la versione di Ubuntu "<strong>{}</strong>" non esiste. Per favore, verificare i dati inseriti.</div>"#, escape(v));
        };
        let lts = month == 4 && year % 2 == 0;
        let age = (now.year as i64 * 12 + now.month as i64) - (year as i64 * 12 + month as i64);
        if age <= if lts {60} else {9} { active.push(v); }
        else if lts && age <= 120 { pro.push(v); }
    }
    let contrib = r##" <a href="#contribuisci" class="btn-contrib">Clicca qui!</a>"##;
    if !active.is_empty() {
        format!(r#"<div class="ubuntu-alert alert-active">Guida testata con Ubuntu: <strong>{}</strong></div>"#, active.join(" "))
    } else if !pro.is_empty() {
        format!(r#"<div class="ubuntu-alert alert-pro">⚠️ <strong>Guida non verificata da molto tempo.</strong> Può contenere informazioni utili per versioni Ubuntu Pro: {}. Vuoi contribuire ad aggiornarla?{contrib}</div>"#, pro.join(", "))
    } else {
        format!(r#"<div class="ubuntu-alert alert-obsolete">🛑 <strong>Guida verificata con versioni obsolete di Ubuntu</strong>, potrebbe non essere più valida. Vuoi contribuire ad aggiornarla?{contrib}</div>"#)
    }
}

fn forum_box(value: &str) -> String {
    let url = if value.starts_with("www.") { format!("https://{value}") } else { value.to_owned() };
    let valid = (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"'|'\''|'<'|'>'))
        && url.split_once("://").is_some_and(|(_, rest)| !rest.is_empty() && !rest.starts_with('/'));
    if valid {
        format!(r#"<div class="link-forum-box">Problemi nella pagina? Segnala <a href="{}">qui</a>.</div>"#, escape(&url))
    } else {
        r#"<div class="ubuntu-alert alert-error">🛑 <strong>Errore nel tag FORUM:</strong> L'URL inserito non sembra essere un link valido al forum di Ubuntu.</div>"#.to_owned()
    }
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

fn render_at(markdown: &str, now: Month) -> Result<RenderedMarkdown, AppError> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events: Vec<_> = Parser::new_ext(markdown, options).into_offset_iter().collect();
    // Inspect original source ranges, before soft breaks become HTML whitespace.
    let max_level = events.iter().filter_map(|(event, range)| {
        if matches!(event, Event::Start(Tag::Paragraph)) {
            wiki_tags(&markdown[range.clone()])
        } else { None }
    }).flatten().filter_map(|tag| match tag {
        WikiTag::Index(level) => Some(level),
        _ => None,
    }).max().unwrap_or(0);
    let mut headings = Vec::new();
    let mut output = Vec::new();
    let mut i = 0;
    let mut inserted_index = false;
    let mut inserted_ubuntu = false;
    let mut inserted_forum = false;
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
            if let Some(tags) = wiki_tags(&markdown[range.clone()]) {
                let mut replacement = String::new();
                for tag in tags {
                    match tag {
                        WikiTag::Index(level) if level == max_level && !inserted_index && !toc_html.is_empty() => {
                            inserted_index = true;
                            replacement.push_str(&format!(r#"<details class="toc-container mobile-only-toc"><summary><strong>Indice</strong></summary>{toc_html}</details>"#));
                        }
                        WikiTag::Ubuntu(value) if !inserted_ubuntu => {
                            inserted_ubuntu = true;
                            replacement.push_str(&ubuntu_box(value, now));
                        }
                        WikiTag::Forum(value) if !inserted_forum => {
                            inserted_forum = true;
                            replacement.push_str(&forum_box(value));
                        }
                        _ => {}
                    }
                    if !replacement.is_empty() { replacement.push('\n'); }
                }
                if !replacement.is_empty() {
                output.push(Event::Html(replacement.into()));
                i += 1;
                while i < events.len() && !matches!(&events[i].0, Event::End(TagEnd::Paragraph)) { i += 1; }
                i += 1;
                continue;
                }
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
    fn render(s: &str) -> RenderedMarkdown { render_at(s, Month {year: 2026, month: 11}).unwrap() }
    #[test] fn standard_markdown() { assert!(render("**ciao**").html.contains("<strong>ciao</strong>")); }
    #[test] fn index_and_heading_ids() {
        let r = render("[IND-2]\n\n# Uno\n\n## Due\n\n### Tre");
        assert!(r.html.contains("id=\"heading-paragraph-0\""));
        assert!(r.html.contains("<details"));
        assert!(r.toc_html.contains("Due"));
        assert!(!r.toc_html.contains("Tre"));
    }
    #[test] fn code_is_not_a_tag() {
        let r = render("```\n[IND]\n[UBU 24.04]\n```\n\n# Uno\n\n`[FORUM https://example.org]`");
        assert!(r.toc_html.is_empty()); assert!(!r.html.contains("ubuntu-alert")); assert!(!r.html.contains("link-forum-box"));
    }
    #[test] fn ubuntu_statuses() {
        for (v, status) in [("24.04", "active"), ("20.04", "pro"), ("14.04", "obsolete"), ("99.99", "error")] {
            assert!(render(&format!("[UBU {v}]")).html.contains(&format!("alert-{status}")));
        }
    }
    #[test] fn forum_link() { assert!(render("[FORUM https://forum.ubuntu-it.org/]").html.contains("link-forum-box")); }
    #[test] fn consecutive_wiki_tags() {
        let r = render("[FORUM https://forum.ubuntu-it.org/]\n[UBU 24.04]\n[IND-2]\n\n# Uno\n\n## Due");
        assert!(r.html.contains("link-forum-box"));
        assert!(r.html.contains("alert-active"));
        assert!(r.html.contains("<details"));
        assert!(r.toc_html.contains("Due"));
    }
    #[test] fn unsafe_html() { assert!(!render("<script>alert(1)</script>").html.contains("<script")); }
    #[test] fn escaped_heading() { assert!(!render("[IND]\n\n# &lt;script&gt;").toc_html.contains("<script")); }
}
