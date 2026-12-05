-- One temporary editing lease per existing page.
CREATE TABLE page_edit_locks (
    page_id INTEGER PRIMARY KEY REFERENCES pages(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    lock_token_hash TEXT NOT NULL UNIQUE CHECK (length(lock_token_hash) = 64),
    base_revision INTEGER NOT NULL CHECK (base_revision > 0),
    acquired_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    expires_at TEXT NOT NULL
);
