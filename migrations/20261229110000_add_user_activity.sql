-- Existing accounts have no reliable last-login history.
ALTER TABLE users ADD COLUMN last_login_at TEXT;

-- Cover per-author counts and latest revision, plus future activity lists.
CREATE INDEX page_revisions_author_recent_idx
    ON page_revisions(author_id, created_at DESC, id DESC);
