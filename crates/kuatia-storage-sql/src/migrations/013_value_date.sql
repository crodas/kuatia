-- The day an entry takes effect, when that differs from the day it was
-- committed (ADR-0027). Nullable because most entries are valued the day they
-- are booked, and NULL means exactly that.
--
-- A filterable projection of `Envelope.value_date`, which the `transfer` JSON
-- already carries, written at commit and never read back, so period queries can
-- be answered by the database rather than by loading every candidate row. The
-- `book` column is the same arrangement.
--
-- `created_at` is untouched and keeps its own meaning: the instant the ledger
-- committed the entry, which is what the balance cache folds its tail against.
ALTER TABLE transfers ADD COLUMN value_date BIGINT;

CREATE INDEX IF NOT EXISTS idx_transfers_value_date ON transfers(value_date);
