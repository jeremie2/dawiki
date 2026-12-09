//! Prepare a sanitized rendering tied to the exact canonical Markdown.

use crate::{error::AppError, markdown::{render_markdown, RenderedMarkdown}};

/// Increment when parser, sanitizer or rendering rules change the cached output.
pub const RENDER_VERSION: i64 = 1;

/// Keep the source and its derived output together so snapshot writes cannot
/// accidentally pair new Markdown with a rendering prepared from another page.
pub struct PreparedRender<'a> {
    markdown: &'a str,
    rendered: RenderedMarkdown,
}

impl<'a> PreparedRender<'a> {
    pub fn new(markdown: &'a str) -> Result<Self, AppError> {
        Ok(Self {
            markdown,
            rendered: render_markdown(markdown)?,
        })
    }

    pub fn markdown(&self) -> &str {
        self.markdown
    }

    pub fn html(&self) -> &str {
        &self.rendered.html
    }

    pub fn toc_html(&self) -> &str {
        &self.rendered.toc_html
    }
}
