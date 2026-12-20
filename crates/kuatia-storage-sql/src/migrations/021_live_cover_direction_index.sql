-- The selection index, rebuilt for the magnitude and the direction (ADR-0047).
--
-- Migration 020 removed idx_live_cover, because the column it ordered no longer
-- exists under that name. This creates it again over the pair that replaced it.
--
-- The side is an equality term now, and it comes before the magnitude. So the
-- whole predicate of a selection read is an equality prefix, the magnitude
-- order comes straight out of the index, and only the two tie-break terms need
-- a temporary B-tree. The DESC is unambiguous for the same reason: the column
-- is a magnitude, and selection always wants the largest legs first, on both
-- sides of the book. Before this the two sides read the index in opposite
-- directions.
--
-- Shared and not per-dialect, because it names columns and no types. The index
-- is sound because the order of the column is the order of the value. On
-- PostgreSQL the column is NUMERIC(39,0). On SQLite it is a 16-byte
-- order-preserving BLOB, which blob_order_matches_numeric_order pins (ADR-0014).
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

CREATE INDEX IF NOT EXISTS idx_live_cover
    ON live_postings(owner, subaccount, asset, direction, magnitude DESC);
