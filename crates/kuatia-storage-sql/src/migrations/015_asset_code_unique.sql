-- A code is how a caller names an asset (ADR-0030), so two rows may not share
-- one. Without this, a get-or-create keyed on the code could register a second
-- EUR under a different id and split every balance in it.
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

CREATE UNIQUE INDEX IF NOT EXISTS idx_assets_code ON assets(code);
