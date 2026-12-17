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
-- The delete runs first, so the NOT NULL add needs no default and leaves none
-- behind. Every insert supplies all three amounts.
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

DELETE FROM balance_projection;

ALTER TABLE balance_projection ADD COLUMN debit_total NUMERIC(39,0) NOT NULL;

ALTER TABLE balance_projection ADD COLUMN credit_total NUMERIC(39,0) NOT NULL;
