-- Mark an explicitly confirmed permanent deletion BEFORE touching storage.
-- Pending rows continue to reserve their storage keys until unlink + fsync
-- succeed. They are no longer recoverable or visible via trash previews.
ALTER TABLE attachment_trash ADD COLUMN purge_pending INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(purge_pending) = 'integer' AND purge_pending IN (0, 1));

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
