-- Make page ownership optional only for explicitly detached identities.
-- Store provenance without a foreign key to the deleted page; the ID, name
-- and public URL remain unchanged. No existing attachment is detached here.
-- Preserve AUTOINCREMENT high-water marks even for IDs already purged.
CREATE TEMP TABLE attachment_old_sequences AS
SELECT name,seq FROM sqlite_sequence WHERE name IN ('attachments','attachment_trash');

-- Stable public identity, independent of the current file and the page path.
-- A NULL active_storage_key means there is no currently published file.
CREATE TABLE attachments_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id > 0),
    owner_page_id INTEGER REFERENCES pages(id) ON DELETE RESTRICT,
    detached_from_path TEXT,
    detached_at TEXT,
    detached_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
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
    CHECK (
        (owner_page_id IS NOT NULL AND detached_from_path IS NULL AND detached_at IS NULL AND detached_by IS NULL)
        OR (
            owner_page_id IS NULL
            AND typeof(detached_from_path) = 'text' AND length(trim(detached_from_path)) > 0
            AND instr(detached_from_path,char(0)) = 0
            AND typeof(detached_at) = 'text' AND datetime(detached_at) IS detached_at
        )
    ),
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
CREATE TABLE attachment_trash_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id > 0),
    attachment_id INTEGER NOT NULL REFERENCES attachments_new(id) ON DELETE RESTRICT,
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
    trashed_by INTEGER REFERENCES users(id) ON DELETE SET NULL,
    purge_pending INTEGER NOT NULL DEFAULT 0
        CHECK (typeof(purge_pending) = 'integer' AND purge_pending IN (0, 1))
);

INSERT INTO attachments_new
    (id,owner_page_id,file_name,created_at,active_storage_key,active_media_type,
     active_size_bytes,active_uploaded_at,active_uploaded_by)
SELECT id,owner_page_id,file_name,created_at,active_storage_key,active_media_type,
       active_size_bytes,active_uploaded_at,active_uploaded_by
FROM attachments;

INSERT INTO attachment_trash_new
    (id,attachment_id,storage_key,media_type,size_bytes,uploaded_at,uploaded_by,
     trashed_at,trashed_by,purge_pending)
SELECT id,attachment_id,storage_key,media_type,size_bytes,uploaded_at,uploaded_by,
       trashed_at,trashed_by,purge_pending
FROM attachment_trash;

-- Drop the dependent table first. No FK is disabled, and the original
-- attachment_references table deliberately has no FK to attachment IDs.
DROP TABLE attachment_trash;
DROP TABLE attachments;
ALTER TABLE attachments_new RENAME TO attachments;
ALTER TABLE attachment_trash_new RENAME TO attachment_trash;

INSERT INTO sqlite_sequence(name,seq)
SELECT old.name,old.seq FROM attachment_old_sequences old
WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence s WHERE s.name=old.name);
UPDATE sqlite_sequence SET seq = MAX(seq,(SELECT old.seq FROM attachment_old_sequences old WHERE old.name=sqlite_sequence.name))
WHERE name IN (SELECT name FROM attachment_old_sequences);
DROP TABLE attachment_old_sequences;

CREATE INDEX idx_attachments_detached ON attachments(id) WHERE owner_page_id IS NULL;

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

-- A pending deletion cannot be made recoverable again or redirected to a
-- different physical file. Its row is removed only after storage cleanup.
CREATE TRIGGER attachment_trash_purge_irreversible
BEFORE UPDATE OF purge_pending, storage_key, attachment_id, id ON attachment_trash
WHEN OLD.purge_pending = 1 AND (
    NEW.purge_pending <> 1 OR NEW.storage_key <> OLD.storage_key
    OR NEW.attachment_id <> OLD.attachment_id OR NEW.id <> OLD.id
)
BEGIN
    SELECT RAISE(ABORT, 'pending purge is irreversible');
END;
