-- Attachment events are snapshots, but do not invalidate content-editing leases.
-- All existing revisions retain their original semantics.
ALTER TABLE page_revisions ADD COLUMN revision_kind TEXT NOT NULL DEFAULT 'content'
    CHECK (revision_kind IN ('content', 'attachment'));
