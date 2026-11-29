-- Markdown is the source of truth; HTML and TOC are rendered on demand.
ALTER TABLE pages DROP COLUMN html;
ALTER TABLE pages DROP COLUMN toc_html;
