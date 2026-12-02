-- The asset registry (ADR-0028). Until now an AssetId was opaque, so 100 of
-- asset 1 could be a dollar or a hundred of them depending on who read it, and
-- the precision lived in whatever application happened to be formatting.
--
-- The id is an INTEGER because an AssetId is a u32, matching the asset columns
-- on postings, live_postings and balance_projection. It is supplied by the
-- caller and never assigned here. The row rides in data as JSON, like books, so
-- a new field needs no migration, and code is duplicated out of it to stay
-- readable in a query.
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

CREATE TABLE IF NOT EXISTS assets (
    id   INTEGER PRIMARY KEY,
    code TEXT NOT NULL,
    data TEXT NOT NULL
);
