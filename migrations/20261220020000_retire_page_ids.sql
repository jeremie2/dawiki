-- Current pages predate AUTOINCREMENT. Preserve their schema and dependent
-- tables; retire deleted IDs forever and allocate new IDs above both sets.
-- No page content/path is retained by this table.
CREATE TABLE retired_page_ids (
    id INTEGER PRIMARY KEY
);

CREATE TRIGGER pages_retire_id
AFTER DELETE ON pages
BEGIN
    INSERT INTO retired_page_ids(id) VALUES(OLD.id);
END;

-- AFTER INSERT also catches an automatically assigned SQLite rowid.
CREATE TRIGGER pages_reject_retired_id
AFTER INSERT ON pages
WHEN EXISTS(SELECT 1 FROM retired_page_ids WHERE id=NEW.id)
BEGIN
    SELECT RAISE(ABORT, 'page identity already retired');
END;

CREATE TRIGGER pages_immutable_id
BEFORE UPDATE OF id ON pages
WHEN NEW.id <> OLD.id
BEGIN
    SELECT RAISE(ABORT, 'page identity is immutable');
END;
