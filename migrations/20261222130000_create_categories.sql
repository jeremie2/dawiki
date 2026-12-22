-- Editorial categories, independent of Markdown and of the page path.
-- A group organizes the catalog; it is not itself a category.
CREATE TABLE categories (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id > 0),
    name TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (
        typeof(name) = 'text' AND length(name) BETWEEN 1 AND 100
        AND name = trim(name) AND name NOT IN ('.', '..')
        AND instr(name, '/') = 0 AND instr(name, char(92)) = 0
        AND instr(name, char(0)) = 0 AND instr(name, char(9)) = 0
        AND instr(name, char(10)) = 0 AND instr(name, char(13)) = 0
        AND instr(name, '?') = 0 AND instr(name, '#') = 0 AND instr(name, '%') = 0
    ),
    category_group TEXT NOT NULL CHECK (category_group IN ('guide', 'servizio', 'comunita'))
);

-- Renaming or regrouping a category preserves its identity.
CREATE TRIGGER categories_immutable_id
BEFORE UPDATE ON categories
WHEN NEW.id <> OLD.id
BEGIN
    SELECT RAISE(ABORT, 'category identity is immutable');
END;

-- Zero or more categories per page. Deleting a page removes associations,
-- not categories. A page in the trash retains its associations.
CREATE TABLE page_categories (
    page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    category_id INTEGER NOT NULL REFERENCES categories(id) ON DELETE RESTRICT,
    PRIMARY KEY (page_id, category_id)
);
CREATE INDEX page_categories_category_idx ON page_categories(category_id, page_id);

-- Independent membership snapshots (to be written by revision_store in
-- the next step). The catalog identity, not a copy of the label, is stored.
-- A category referenced even by an old revision cannot be hard-deleted.
CREATE TABLE page_revision_categories (
    revision_id INTEGER NOT NULL REFERENCES page_revisions(id) ON DELETE CASCADE,
    category_id INTEGER NOT NULL REFERENCES categories(id) ON DELETE RESTRICT,
    PRIMARY KEY (revision_id, category_id)
);
CREATE INDEX page_revision_categories_category_idx
    ON page_revision_categories(category_id, revision_id);

-- Seed only the catalog. Existing pages/revisions remain uncategorized.
INSERT INTO categories (name, category_group) VALUES
    ('Accessibilità', 'guide'),
    ('Amministrazione', 'guide'),
    ('Emulatori', 'guide'),
    ('Giochi', 'guide'),
    ('Grafica', 'guide'),
    ('Hardware', 'guide'),
    ('InstallazioneSistema', 'guide'),
    ('Internet', 'guide'),
    ('Multimedia', 'guide'),
    ('Produttivita', 'guide'),
    ('Programmazione', 'guide'),
    ('Radioamatori', 'guide'),
    ('Scienza', 'guide'),
    ('Server', 'guide'),
    ('Sicurezza', 'guide'),
    ('Virtualizzazione', 'guide'),
    ('Homepage', 'servizio'),
    ('NuoviDocumenti', 'servizio'),
    ('DaRevisionare', 'servizio'),
    ('WikiDoc', 'servizio'),
    ('GruppoConsiglio', 'comunita'),
    ('GruppoDoc', 'comunita'),
    ('GruppoForum', 'comunita'),
    ('GruppoIrc', 'comunita'),
    ('GruppoPromozione', 'comunita'),
    ('GruppoSistemisti', 'comunita'),
    ('GruppoSviluppo', 'comunita'),
    ('GruppoTraduzione', 'comunita'),
    ('GruppoWeb', 'comunita');
