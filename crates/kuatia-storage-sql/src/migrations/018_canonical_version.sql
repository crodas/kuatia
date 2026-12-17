-- The canonical version that wrote each transfer (ADR-0038). Tamper evidence
-- recomputes a stored id from the canonical bytes and compares it, and the
-- version byte is part of that preimage. So a recompute under the current
-- version reports every row written under an older one as tampered, which is
-- the trap the audit walk exists to avoid.
--
-- The column is nullable on purpose. A row already present was written under a
-- version nobody recorded, and that version cannot be recovered. A default of
-- the current version would assert something false about it, so NULL means
-- unknown and the walk reports such a row as unverifiable rather than tampered.
-- Every row written from now on carries the version that wrote it.
--
-- No semicolon belongs in these comments: the migration runner splits the file
-- on them, so one here would be read as the start of a statement.

ALTER TABLE transfers ADD COLUMN canonical_version SMALLINT;
