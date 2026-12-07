-- Optional editorial metadata, both current and historical.
-- Existing pages and revisions start with NULL forum topics and no associations.
ALTER TABLE pages ADD COLUMN forum_topic_id INTEGER
    CHECK (forum_topic_id IS NULL OR (typeof(forum_topic_id) = 'integer' AND forum_topic_id > 0));

ALTER TABLE page_revisions ADD COLUMN forum_topic_id INTEGER
    CHECK (forum_topic_id IS NULL OR (typeof(forum_topic_id) = 'integer' AND forum_topic_id > 0));

-- Series identifiers are text, not decimal numbers; point releases share a series.
-- standard_support_ends_on is the first UTC date outside standard desktop support.
CREATE TABLE ubuntu_releases (
    version TEXT PRIMARY KEY NOT NULL,
    is_lts INTEGER NOT NULL CHECK (is_lts IN (0, 1)),
    released_on TEXT NOT NULL
        CHECK (date(released_on, '+0 days') IS released_on
               AND released_on >= '2004-01-01' AND released_on < '2100-01-01'),
    standard_support_ends_on TEXT NOT NULL
        CHECK (date(standard_support_ends_on, '+0 days') IS standard_support_ends_on
               AND standard_support_ends_on > released_on),
    CHECK (version = printf('%d.%02d',
        CAST(strftime('%Y', released_on) AS INTEGER) % 100,
        CAST(strftime('%m', released_on) AS INTEGER)))
);

-- Store selections independently of support status. Never remove expired series.
CREATE TABLE page_ubuntu_releases (
    page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    version TEXT NOT NULL REFERENCES ubuntu_releases(version) ON DELETE RESTRICT,
    PRIMARY KEY (page_id, version)
);

CREATE INDEX page_ubuntu_releases_version_idx ON page_ubuntu_releases(version);

CREATE TABLE page_revision_ubuntu_releases (
    revision_id INTEGER NOT NULL REFERENCES page_revisions(id) ON DELETE CASCADE,
    version TEXT NOT NULL REFERENCES ubuntu_releases(version) ON DELETE RESTRICT,
    PRIMARY KEY (revision_id, version)
);

CREATE INDEX page_revision_ubuntu_releases_version_idx ON page_revision_ubuntu_releases(version);

-- Sources (checked 2026-12-06):
-- https://ubuntu.com/project/docs/release-team/list-of-releases/
-- https://ubuntu.com/security/esm (standard support, not Pro/ESM/Legacy)
-- https://ubuntu.com/project/docs/contributors/bug-triage/bug-responses/
-- https://lists.ubuntu.com/archives/ubuntu-security-announce/2026-July/010877.html
-- https://ubuntu.com/blog/ubuntu-4-10-end-of-support-cycle
-- Where Canonical publishes only an end month, use the first day of the next
-- month provisionally; update with a NEW migration once exact dates are known.
-- For 6.06, 8.04 and 10.04 LTS use the historical desktop support deadline.
INSERT INTO ubuntu_releases (version, is_lts, released_on, standard_support_ends_on) VALUES
    ('4.10',  0, '2004-10-20', '2006-04-30'),
    ('5.04',  0, '2005-04-08', '2006-10-31'),
    ('5.10',  0, '2005-10-12', '2007-04-13'),
    ('6.06',  1, '2006-06-01', '2009-07-14'),
    ('6.10',  0, '2006-10-26', '2008-04-26'),
    ('7.04',  0, '2007-04-19', '2008-10-19'),
    ('7.10',  0, '2007-10-18', '2009-04-18'),
    ('8.04',  1, '2008-04-24', '2011-05-12'),
    ('8.10',  0, '2008-10-30', '2010-04-30'),
    ('9.04',  0, '2009-04-23', '2010-10-23'),
    ('9.10',  0, '2009-10-29', '2011-04-30'),
    ('10.04', 1, '2010-04-29', '2013-05-09'),
    ('10.10', 0, '2010-10-10', '2012-04-10'),
    ('11.04', 0, '2011-04-28', '2012-10-28'),
    ('11.10', 0, '2011-10-13', '2013-05-09'),
    ('12.04', 1, '2012-04-26', '2017-04-28'),
    ('12.10', 0, '2012-10-18', '2014-05-16'),
    ('13.04', 0, '2013-04-25', '2014-01-27'),
    ('13.10', 0, '2013-10-17', '2014-07-17'),
    ('14.04', 1, '2014-04-17', '2019-04-25'),
    ('14.10', 0, '2014-10-23', '2015-07-23'),
    ('15.04', 0, '2015-04-23', '2016-02-04'),
    ('15.10', 0, '2015-10-22', '2016-07-28'),
    ('16.04', 1, '2016-04-21', '2021-04-29'),
    ('16.10', 0, '2016-10-13', '2017-07-20'),
    ('17.04', 0, '2017-04-13', '2018-01-13'),
    ('17.10', 0, '2017-10-19', '2018-07-19'),
    ('18.04', 1, '2018-04-26', '2023-06-01'),
    ('18.10', 0, '2018-10-18', '2019-07-18'),
    ('19.04', 0, '2019-04-18', '2020-01-23'),
    ('19.10', 0, '2019-10-17', '2020-07-17'),
    ('20.04', 1, '2020-04-23', '2025-06-01'),
    ('20.10', 0, '2020-10-22', '2021-07-22'),
    ('21.04', 0, '2021-04-22', '2022-01-20'),
    ('21.10', 0, '2021-10-14', '2022-07-14'),
    ('22.04', 1, '2022-04-21', '2027-06-01'),
    ('22.10', 0, '2022-10-20', '2023-07-20'),
    ('23.04', 0, '2023-04-20', '2024-01-25'),
    ('23.10', 0, '2023-10-12', '2024-07-11'),
    ('24.04', 1, '2024-04-25', '2029-06-01'),
    ('24.10', 0, '2024-10-10', '2025-07-10'),
    ('25.04', 0, '2025-04-17', '2026-01-15'),
    ('25.10', 0, '2025-10-09', '2026-07-09'),
    ('26.04', 1, '2026-04-23', '2031-06-01'),
    ('26.10', 0, '2026-10-15', '2027-08-01');
