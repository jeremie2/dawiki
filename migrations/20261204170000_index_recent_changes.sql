CREATE INDEX page_revisions_recent_idx
ON page_revisions (created_at DESC, id DESC);
