-- The amount column splits into a magnitude and a direction (ADR-0047). The
-- sign of a column was the direction, so a reader had to know the convention,
-- and a cache point carried three money columns that did not mean the same
-- thing with nothing in the schema to say so. Every money column is a
-- non-negative magnitude now, and a direction column beside it names the side.
-- The one directed value left in SQL is the result of the grouped sum, which is
-- directed because netting a debit against a credit is what that aggregate is
-- for.
--
-- 0 is a debit and 1 is a credit, which is the declaration order of Direction.
-- A zero magnitude is a credit, which is the normalization the amount type
-- itself applies, so the equality predicate of a selection read needs no case
-- for zero.
--
-- The column is renamed and not reused. A stale SELECT that still names value
-- then fails when it prepares, where one that read a value whose meaning had
-- changed would return a number that is wrong only for a debit.
--
-- The direction column is added nullable, backfilled, and only then made NOT
-- NULL, so no default is ever left behind. A default of credit is the hazard
-- this record is about: an INSERT that forgot the column would write a credit
-- leg in silence.
--
-- NUMERIC(39,0) is signed, so ABS and the comparison against zero are native
-- here. No row is destroyed.
--
-- This converts the columns. It does not convert the envelope JSON in
-- transfers.transfer, which held a leg as an asset and one value, and now needs
-- a magnitude and a direction. A row written before the refactor fails to
-- decode on a missing field, which is loud. ADR-0041 still governs such a
-- database.
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

DROP INDEX IF EXISTS idx_live_cover;

ALTER TABLE postings ADD COLUMN direction SMALLINT;

UPDATE postings SET direction = CASE WHEN value < 0 THEN 0 ELSE 1 END, value = ABS(value);

ALTER TABLE postings ALTER COLUMN direction SET NOT NULL;

ALTER TABLE postings RENAME COLUMN value TO magnitude;

ALTER TABLE postings ADD CONSTRAINT postings_magnitude_nonneg CHECK (magnitude >= 0);

ALTER TABLE postings ADD CONSTRAINT postings_direction_valid CHECK (direction IN (0, 1));

ALTER TABLE live_postings ADD COLUMN direction SMALLINT;

UPDATE live_postings SET direction = CASE WHEN value < 0 THEN 0 ELSE 1 END, value = ABS(value);

ALTER TABLE live_postings ALTER COLUMN direction SET NOT NULL;

ALTER TABLE live_postings RENAME COLUMN value TO magnitude;

ALTER TABLE live_postings ADD CONSTRAINT live_postings_magnitude_nonneg CHECK (magnitude >= 0);

ALTER TABLE live_postings ADD CONSTRAINT live_postings_direction_valid CHECK (direction IN (0, 1));

ALTER TABLE balance_projection ADD COLUMN balance_direction SMALLINT;

UPDATE balance_projection SET balance_direction = CASE WHEN balance < 0 THEN 0 ELSE 1 END, balance = ABS(balance);

ALTER TABLE balance_projection ALTER COLUMN balance_direction SET NOT NULL;

ALTER TABLE balance_projection RENAME COLUMN balance TO balance_magnitude;

ALTER TABLE balance_projection ADD CONSTRAINT balance_projection_magnitudes_nonneg CHECK (balance_magnitude >= 0 AND debit_total >= 0 AND credit_total >= 0);

ALTER TABLE balance_projection ADD CONSTRAINT balance_projection_direction_valid CHECK (balance_direction IN (0, 1));
