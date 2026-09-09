-- Money columns become a 16-byte BLOB holding the order-preserving encoding, so
-- the database can sum them with kuatia_i128_sum and order them with a plain
-- byte comparison (ADR-0024, superseding ADR-0011's text storage). The width is
-- fixed at i128 whatever the `i128` cargo feature selects.
--
-- SQLite cannot change a column's type in place, so each table is rebuilt, in
-- the same shape migrations 004 and 008 already use. The conversion is
-- kuatia_i128_from_text, registered by kuatia_storage_sql install_drivers.
-- SQLite resolves function names when it prepares a statement, so a missing
-- installation fails here rather than later.
CREATE TABLE postings_new (
    transfer_id TEXT NOT NULL,
    idx         SMALLINT NOT NULL,
    owner       BIGINT NOT NULL,
    subaccount  BIGINT NOT NULL DEFAULT 0,
    asset       INTEGER NOT NULL,
    value       BLOB NOT NULL,
    PRIMARY KEY (transfer_id, idx)
);

INSERT INTO postings_new (transfer_id, idx, owner, subaccount, asset, value) SELECT transfer_id, idx, owner, subaccount, asset, kuatia_i128_from_text(value) FROM postings;

DROP TABLE postings;

ALTER TABLE postings_new RENAME TO postings;

CREATE INDEX IF NOT EXISTS idx_postings_owner ON postings(owner, subaccount, asset);

CREATE TABLE live_postings_new (
    transfer_id TEXT NOT NULL,
    idx         SMALLINT NOT NULL,
    owner       BIGINT NOT NULL,
    subaccount  BIGINT NOT NULL DEFAULT 0,
    asset       INTEGER NOT NULL,
    value       BLOB NOT NULL,
    reservation BIGINT,
    PRIMARY KEY (transfer_id, idx)
);

INSERT INTO live_postings_new (transfer_id, idx, owner, subaccount, asset, value, reservation) SELECT transfer_id, idx, owner, subaccount, asset, kuatia_i128_from_text(value), reservation FROM live_postings;

DROP TABLE live_postings;

ALTER TABLE live_postings_new RENAME TO live_postings;

CREATE INDEX IF NOT EXISTS idx_live_owner ON live_postings(owner, subaccount, asset);

CREATE TABLE balance_projection_new (
    id         BIGINT  NOT NULL,
    account    BIGINT  NOT NULL,
    subaccount BIGINT  NOT NULL DEFAULT 0,
    asset      INTEGER NOT NULL,
    balance    BLOB    NOT NULL,
    watermark  BIGINT  NOT NULL,
    PRIMARY KEY (id)
);

INSERT INTO balance_projection_new (id, account, subaccount, asset, balance, watermark) SELECT id, account, subaccount, asset, kuatia_i128_from_text(balance), watermark FROM balance_projection;

DROP TABLE balance_projection;

ALTER TABLE balance_projection_new RENAME TO balance_projection;

CREATE INDEX IF NOT EXISTS idx_balance_projection_closest ON balance_projection (account, subaccount, asset, watermark, id);
