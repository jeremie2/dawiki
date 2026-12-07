-- Ordinary Ubuntu Pro / ESM coverage, excluding the optional Legacy add-on.
-- Dates are exclusive, as for standard_support_ends_on.
-- Canonical schedule (https://ubuntu.com/security/esm), checked 2026-12-06.
-- If only a month is published, the first day of the next month is provisional.
-- 12.04 historical ESM: https://ubuntu.com/project/docs/release-team/list-of-releases/
ALTER TABLE ubuntu_releases ADD COLUMN pro_support_ends_on TEXT
    CHECK (pro_support_ends_on IS NULL OR (
        is_lts = 1
        AND date(pro_support_ends_on, '+0 days') IS pro_support_ends_on
        AND pro_support_ends_on > standard_support_ends_on
    ));

UPDATE ubuntu_releases SET pro_support_ends_on = CASE version
    WHEN '12.04' THEN '2019-05-01'
    WHEN '14.04' THEN '2024-06-01'
    WHEN '16.04' THEN '2026-06-01'
    WHEN '18.04' THEN '2028-06-01'
    WHEN '20.04' THEN '2030-06-01'
    WHEN '22.04' THEN '2032-06-01'
    WHEN '24.04' THEN '2034-06-01'
    WHEN '26.04' THEN '2036-06-01'
END WHERE version IN ('12.04', '14.04', '16.04', '18.04', '20.04', '22.04', '24.04', '26.04');
