use ammonia::Builder;

use crate::error::AppError;

/// Shared allowlist for rendering and inspecting already-sanitized HTML.
pub(crate) fn page_html_cleaner() -> Builder<'static> {
    let mut cleaner = Builder::default();

    cleaner
        .add_tags(["details", "summary"])
        .add_generic_attributes(["class", "id", "align", "width", "height"])
        .add_tag_attributes("a", ["target"])
        .add_tag_attributes("img", ["loading", "decoding"])
        // pulldown-cmark expresses Markdown table alignment as inline styles.
        // Permit ONLY these complete values on table cells, not arbitrary CSS.
        .add_tag_attribute_values("th", "style", &["text-align: left", "text-align: center", "text-align: right"])
        .add_tag_attribute_values("td", "style", &["text-align: left", "text-align: center", "text-align: right"]);

    cleaner
}

/// Apply the HTML allowlist after rendering, including custom wiki fragments.
/// This is not used for literal source display, which requires HTML escaping.
pub fn sanitize_page_html(unsafe_html: &str) -> Result<String, AppError> {
    Ok(page_html_cleaner().clean(unsafe_html).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_simple_html() {
        let input = "<p>Testo</p>";
        let output = sanitize_page_html(input).unwrap();

        assert_eq!(output, "<p>Testo</p>");
    }

    #[test]
    fn preserves_allowed_tag_and_class() {
        let input = "<div class=\"wiki-alert\">Attenzione</div>";
        let output = sanitize_page_html(input).unwrap();

        assert!(output.contains("class=\"wiki-alert\""));
    }

    #[test]
    fn removes_script_tag() {
        let input = "<p>Sicuro</p><script>alert('x')</script>";
        let output = sanitize_page_html(input).unwrap();

        assert!(!output.contains("<script>"));
        assert!(!output.contains("alert"));
    }

    #[test]
    fn removes_event_handler() {
        let input = "<p onclick=\"alert('x')\">Testo</p>";
        let output = sanitize_page_html(input).unwrap();

        assert!(!output.contains("onclick"));
    }

    #[test]
    fn removes_javascript_url() {
        let input = "<a href=\"javascript:alert('x')\">Link</a>";
        let output = sanitize_page_html(input).unwrap();

        assert!(!output.contains("javascript:"));
    }

    #[test]
    fn preserves_target_attribute() {
        let input = "<a href=\"https://example.com\" target=\"_blank\">Link</a>";
        let output = sanitize_page_html(input).unwrap();

        assert!(output.contains("target=\"_blank\""));
    }

    #[test]
    fn keeps_optional_shadow_without_allowing_inline_style_or_events() {
        let input = r#"<div align="center"><img src="/~media/12/test.png" width="400" class="img-shadow" style="position:fixed" onclick="alert(1)" alt="Test"></div>"#;
        let output = sanitize_page_html(input).unwrap();
        assert!(output.contains("class=\"img-shadow\""));
        assert!(output.contains("src=\"/~media/12/test.png\""));
        assert!(output.contains("align=\"center\""));
        assert!(output.contains("width=\"400\""));
        assert!(!output.contains("style="));
        assert!(!output.contains("onclick="));
    }

    #[test]
    fn only_exact_table_alignment_styles_are_allowed() {
        let input = r#"<table><thead><tr><th style="text-align: center">H</th><th style="text-align: right; position: fixed">H2</th></tr></thead><tbody><tr><td style="text-align: left" onclick="alert(1)">A</td><td style="background: url(https://example.com/image.png)">B</td></tr><tr><td style="text-align: right">C</td><td style="text-align: center; display: none">D</td></tr></tbody></table><p style="text-align: center">P</p>"#;
        let output = sanitize_page_html(input).unwrap();
        assert!(output.contains(r#"<th style="text-align: center">H</th>"#));
        assert!(output.contains(r#"<td style="text-align: left">A</td>"#));
        assert!(output.contains(r#"<td style="text-align: right">C</td>"#));
        assert_eq!(output.matches("style=").count(), 3);
        assert!(output.contains("<th>H2</th>"));
        assert!(output.contains("<td>B</td>"));
        assert!(output.contains("<td>D</td>"));
        assert!(output.contains("<p>P</p>"));
        assert!(!output.contains("onclick"));
        assert!(!output.contains("position:"));
        assert!(!output.contains("background:"));
    }

    #[test]
    fn preserves_image_attributes() {
        let input = "<img src=\"https://example.com/image.png\" loading=\"lazy\" decoding=\"async\">";
        let output = sanitize_page_html(input).unwrap();

        assert!(output.contains("loading=\"lazy\""));
        assert!(output.contains("decoding=\"async\""));
    }
}