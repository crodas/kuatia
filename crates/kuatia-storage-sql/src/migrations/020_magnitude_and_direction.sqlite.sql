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
-- Here the amount column is the 16-byte sign-flipped order-preserving BLOB, so
-- a negative row is one that sorts below the encoding of zero, which is X'80'
-- and then fifteen zero bytes. That comparison is exact and not a trick: the
-- encoding keeps the order of the value, which blob_order_matches_numeric_order
-- pins, so the byte comparison of SQLite is the numeric one. The magnitude
-- needs kuatia_i128_abs, registered by kuatia_storage_sql install_drivers, the
-- way migration 011 needed kuatia_i128_from_text. SQLite resolves a function
-- name when it prepares a statement, so a missing installation fails here.
--
-- SQLite cannot add a NOT NULL column with no default, so each table is
-- rebuilt, in the shape migrations 004, 008, 011 and 017 already use. The
-- rebuild drops idx_live_cover with the table, and migration 021 creates it in
-- its new shape. No row is destroyed.
--
-- This converts the columns. It does not convert the envelope JSON in
-- transfers.transfer, which held a leg as an asset and one value, and now needs
-- a magnitude and a direction. A row written before the refactor fails to
-- decode on a missing field, which is loud. ADR-0041 still governs such a
-- database.
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

CREATE TABLE postings_new (
    transfer_id TEXT     NOT NULL,
    idx         SMALLINT NOT NULL,
    owner       BIGINT   NOT NULL,
    subaccount  BIGINT   NOT NULL DEFAULT 0,
    asset       INTEGER  NOT NULL,
    magnitude   BLOB     NOT NULL CHECK (magnitude >= X'80000000000000000000000000000000'),
    direction   SMALLINT NOT NULL CHECK (direction IN (0, 1)),
    PRIMARY KEY (transfer_id, idx)
);

INSERT INTO postings_new (transfer_id, idx, owner, subaccount, asset, magnitude, direction) SELECT transfer_id, idx, owner, subaccount, asset, kuatia_i128_abs(value), CASE WHEN value < X'80000000000000000000000000000000' THEN 0 ELSE 1 END FROM postings;

DROP TABLE postings;

ALTER TABLE postings_new RENAME TO postings;

CREATE INDEX IF NOT EXISTS idx_postings_owner ON postings(owner, subaccount, asset);

CREATE TABLE live_postings_new (
    transfer_id TEXT     NOT NULL,
    idx         SMALLINT NOT NULL,
    owner       BIGINT   NOT NULL,
    subaccount  BIGINT   NOT NULL DEFAULT 0,
    asset       INTEGER  NOT NULL,
    magnitude   BLOB     NOT NULL CHECK (magnitude >= X'80000000000000000000000000000000'),
    direction   SMALLINT NOT NULL CHECK (direction IN (0, 1)),
    PRIMARY KEY (transfer_id, idx)
);

INSERT INTO live_postings_new (transfer_id, idx, owner, subaccount, asset, magnitude, direction) SELECT transfer_id, idx, owner, subaccount, asset, kuatia_i128_abs(value), CASE WHEN value < X'80000000000000000000000000000000' THEN 0 ELSE 1 END FROM live_postings;

DROP TABLE live_postings;

ALTER TABLE live_postings_new RENAME TO live_postings;

CREATE INDEX IF NOT EXISTS idx_live_owner ON live_postings(owner, subaccount, asset);

CREATE TABLE balance_projection_new (
    id                BIGINT   NOT NULL,
    account           BIGINT   NOT NULL,
    subaccount        BIGINT   NOT NULL DEFAULT 0,
    asset             INTEGER  NOT NULL,
    balance_magnitude BLOB     NOT NULL CHECK (balance_magnitude >= X'80000000000000000000000000000000'),
    balance_direction SMALLINT NOT NULL CHECK (balance_direction IN (0, 1)),
    debit_total       BLOB     NOT NULL CHECK (debit_total >= X'80000000000000000000000000000000'),
    credit_total      BLOB     NOT NULL CHECK (credit_total >= X'80000000000000000000000000000000'),
    watermark         BIGINT   NOT NULL,
    PRIMARY KEY (id)
);

INSERT INTO balance_projection_new (id, account, subaccount, asset, balance_magnitude, balance_direction, debit_total, credit_total, watermark) SELECT id, account, subaccount, asset, kuatia_i128_abs(balance), CASE WHEN balance < X'80000000000000000000000000000000' THEN 0 ELSE 1 END, debit_total, credit_total, watermark FROM balance_projection;

DROP TABLE balance_projection;

ALTER TABLE balance_projection_new RENAME TO balance_projection;

CREATE INDEX IF NOT EXISTS idx_balance_projection_closest ON balance_projection (account, subaccount, asset, watermark, id);
