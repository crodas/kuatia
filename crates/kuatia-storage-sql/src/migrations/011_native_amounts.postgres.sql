-- Money columns become native NUMERIC(39,0) so the database can sum, order and
-- range-filter an amount exactly (ADR-0024, superseding ADR-0011's text
-- storage). 39 digits is the width of i128, so the column holds the full range
-- whatever the `i128` cargo feature selects. ALTER ... TYPE rewrites the table
-- and keeps the existing indexes.
ALTER TABLE postings ALTER COLUMN value TYPE NUMERIC(39,0) USING value::numeric;

ALTER TABLE live_postings ALTER COLUMN value TYPE NUMERIC(39,0) USING value::numeric;

ALTER TABLE balance_projection ALTER COLUMN balance TYPE NUMERIC(39,0) USING balance::numeric;
