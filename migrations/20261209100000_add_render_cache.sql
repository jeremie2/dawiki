-- Markdown remains canonical. Cache only the current page, never its revisions.
-- NULL means that the page has not been rendered yet (or was invalidated).
-- Empty HTML/TOC strings are valid rendered content.
ALTER TABLE pages ADD COLUMN html TEXT;
ALTER TABLE pages ADD COLUMN toc_html TEXT;
ALTER TABLE pages ADD COLUMN render_version INTEGER
    CHECK (
        (render_version IS NULL AND html IS NULL AND toc_html IS NULL)
        OR (
            typeof(render_version) = 'integer' AND render_version > 0
            AND typeof(html) = 'text' AND typeof(toc_html) = 'text'
        )
    );
