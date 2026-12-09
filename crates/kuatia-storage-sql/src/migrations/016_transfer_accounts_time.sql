-- The commit time of a transfer, copied onto each of its participation rows.
--
-- `fold_tail` of the balance cache asks for one account's transfers since a
-- watermark (ADR-0019). No index could answer that: the account lived on
-- `transfer_accounts` and the time on `transfers`, so either join order scanned
-- without bound. That is the read every `balance()` of a long-lived account
-- goes through.
--
-- The copy is written in the same transaction as the row it belongs to and
-- never updated, so it cannot drift from `transfers.created_at`. The default of
-- zero exists only for the backfill below, which gives every existing row its
-- real time.
ALTER TABLE transfer_accounts ADD COLUMN created_at BIGINT NOT NULL DEFAULT 0;

UPDATE transfer_accounts
SET created_at = (
    SELECT created_at FROM transfers WHERE transfers.id = transfer_accounts.transfer_id
);

CREATE INDEX IF NOT EXISTS idx_xfer_acct_time
    ON transfer_accounts(account_id, subaccount, created_at);
