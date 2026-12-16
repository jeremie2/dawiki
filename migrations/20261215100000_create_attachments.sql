-- Stable public identity, independent of the current file and the page path.
-- A NULL active_storage_key means there is no currently published file.
CREATE TABLE attachments (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id > 0),
    owner_page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE RESTRICT,
    file_name TEXT NOT NULL CHECK (
        typeof(file_name) = 'text' AND length(trim(file_name)) > 0
        AND file_name NOT IN ('.', '..')
        AND instr(file_name, '/') = 0 AND instr(file_name, char(92)) = 0
        AND instr(file_name, char(0)) = 0
    ),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    active_storage_key TEXT UNIQUE,
    active_media_type TEXT,
    active_size_bytes INTEGER,
    active_uploaded_at TEXT,
    active_uploaded_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
    UNIQUE (owner_page_id, file_name),
    CHECK (
        (active_storage_key IS NULL AND active_media_type IS NULL
         AND active_size_bytes IS NULL AND active_uploaded_at IS NULL
         AND active_uploaded_by IS NULL)
        OR (
            typeof(active_storage_key) = 'text'
            AND length(active_storage_key) = 64
            AND active_storage_key NOT GLOB '*[^0-9a-f]*'
            AND instr(active_storage_key, char(0)) = 0
            AND typeof(active_media_type) = 'text' AND length(trim(active_media_type)) > 0
            AND typeof(active_size_bytes) = 'integer' AND active_size_bytes > 0
            AND typeof(active_uploaded_at) = 'text' AND length(trim(active_uploaded_at)) > 0
        )
    )
);

-- Each trash row is an unpublished physical file, NOT a new public attachment.
-- An identity can have several discarded files, but only one active file.
CREATE TABLE attachment_trash (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id > 0),
    attachment_id INTEGER NOT NULL REFERENCES attachments(id) ON DELETE RESTRICT,
    storage_key TEXT NOT NULL UNIQUE CHECK (
        typeof(storage_key) = 'text' AND length(storage_key) = 64
        AND storage_key NOT GLOB '*[^0-9a-f]*' AND instr(storage_key, char(0)) = 0
    ),
    media_type TEXT NOT NULL CHECK (
        typeof(media_type) = 'text' AND length(trim(media_type)) > 0
    ),
    size_bytes INTEGER NOT NULL CHECK (typeof(size_bytes) = 'integer' AND size_bytes > 0),
    uploaded_at TEXT NOT NULL CHECK (typeof(uploaded_at) = 'text' AND length(trim(uploaded_at)) > 0),
    uploaded_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
    trashed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    trashed_by INTEGER REFERENCES users(id) ON DELETE SET NULL
);

CREATE INDEX idx_attachment_trash_attachment
    ON attachment_trash(attachment_id, id);

-- The opaque storage key must identify only one physical file, active OR trashed.
-- Move metadata between the two tables in one transaction (remove source first).
CREATE TRIGGER attachments_storage_insert
BEFORE INSERT ON attachments
WHEN EXISTS (SELECT 1 FROM attachment_trash WHERE storage_key = NEW.active_storage_key)
BEGIN
    SELECT RAISE(ABORT, 'storage key already in trash');
END;

CREATE TRIGGER attachments_storage_update
BEFORE UPDATE OF active_storage_key ON attachments
WHEN EXISTS (SELECT 1 FROM attachment_trash WHERE storage_key = NEW.active_storage_key)
BEGIN
    SELECT RAISE(ABORT, 'storage key already in trash');
END;

CREATE TRIGGER attachment_trash_storage_insert
BEFORE INSERT ON attachment_trash
WHEN EXISTS (SELECT 1 FROM attachments WHERE active_storage_key = NEW.storage_key)
BEGIN
    SELECT RAISE(ABORT, 'storage key already active');
END;

CREATE TRIGGER attachment_trash_storage_update
BEFORE UPDATE OF storage_key ON attachment_trash
WHEN EXISTS (SELECT 1 FROM attachments WHERE active_storage_key = NEW.storage_key)
BEGIN
    SELECT RAISE(ABORT, 'storage key already active');
END;

-- Filenames and IDs are part of the public URL and must stay stable.
CREATE TRIGGER attachments_stable_identity
BEFORE UPDATE OF id, file_name ON attachments
WHEN NEW.id <> OLD.id OR NEW.file_name <> OLD.file_name
BEGIN
    SELECT RAISE(ABORT, 'attachment identity is immutable');
END;

-- An owner cannot be deleted while attachment identities remain. An active
-- identity must go through the explicit trash workflow before being removed.
CREATE TRIGGER attachments_protect_active
BEFORE DELETE ON attachments
WHEN OLD.active_storage_key IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'attachment still active');
END;

-- Actual URLs from CURRENT pages, not historical revisions. Intentionally no
-- foreign key on attachment_id: dangling URLs (unknown ID or mismatched name)
-- must remain discoverable as well, even after a permanent deletion.
CREATE TABLE attachment_references (
    page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    attachment_id INTEGER NOT NULL CHECK (
        typeof(attachment_id) = 'integer' AND attachment_id > 0
    ),
    file_name TEXT NOT NULL CHECK (typeof(file_name) = 'text' AND length(file_name) > 0),
    PRIMARY KEY (page_id, attachment_id, file_name)
);

CREATE INDEX idx_attachment_references_target
    ON attachment_references(attachment_id, file_name, page_id);
