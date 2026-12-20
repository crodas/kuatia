-- The amount column, in the index that posting selection seeks.
--
-- Selection asks for the largest legs of one side that cover a net, which is an
-- ORDER BY on the amount and a LIMIT. With idx_live_owner the engine matched
-- the account bucket, then sorted the whole bucket in a temporary B-tree, so
-- the LIMIT stopped nothing. The account at the boundary of the ledger holds
-- the bucket that grows with the whole ledger, and it is the account every
-- payment out of the ledger draws on.
--
-- Descending, because the credit side is the common one: an account that
-- forbids overdraft and an account with no bound both settle a net debit by
-- consuming credit legs. The debit side reads the mirror of that order, and
-- both backends scan an index in either direction.
--
-- The index is sound because the order of the column is the order of the
-- value. On PostgreSQL the column is NUMERIC(39,0). On SQLite it is a 16-byte
-- order-preserving BLOB, which blob_order_matches_numeric_order pins (ADR-0014).
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

CREATE INDEX IF NOT EXISTS idx_live_cover
    ON live_postings(owner, subaccount, asset, value DESC);
