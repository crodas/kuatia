-- The turnover of an account, beside its balance (ADR-0032). A balance says
-- where an account stands and cannot say how much passed through it, so a cache
-- point now carries a gross debit and a gross credit as well. Both are
-- magnitudes and both are monotonic, because nothing decrements a turnover.
--
-- The existing cache points go. The two columns are NOT NULL, and a zero on an
-- old row would assert a turnover of zero at a watermark where the real figure
-- is unknown. A cache point is a disposable, rebuildable read accelerator and
-- never the source of truth (ADR-0013), so the next balance read folds from
-- zero and appends a fresh point. No balance changes and no posting is touched.
--
-- SQLite refuses a NOT NULL column with no default whether or not the table
-- holds rows, so the table is rebuilt, in the shape migrations 004, 008 and 011
-- already use. There is no INSERT, because the rows are discarded on purpose.
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

CREATE TABLE balance_projection_new (
    id           BIGINT  NOT NULL,
    account      BIGINT  NOT NULL,
    subaccount   BIGINT  NOT NULL DEFAULT 0,
    asset        INTEGER NOT NULL,
    balance      BLOB    NOT NULL,
    debit_total  BLOB    NOT NULL,
    credit_total BLOB    NOT NULL,
    watermark    BIGINT  NOT NULL,
    PRIMARY KEY (id)
);

DROP TABLE balance_projection;

ALTER TABLE balance_projection_new RENAME TO balance_projection;

CREATE INDEX IF NOT EXISTS idx_balance_projection_closest ON balance_projection (account, subaccount, asset, watermark, id);
