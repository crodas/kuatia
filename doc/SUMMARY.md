# Summary

[Kuatia](README.md) [Glossary](glossary.md)

# Concepts

- [Architecture](architecture.md)
- [Accounts](accounts.md)
- [Transfers](transfers.md)
- [Pending states](pending-states.md)
- [Inflight holds](inflight.md)

# Examples

- [Examples](examples/README.md)
  - [The two balance constraints](examples/overdraft.md)
  - [Currency exchange](examples/exchange.md)
  - [Retail point of sale](examples/retail.md)
  - [Runnable programs](examples/runnable.md)

# Accounting

- [Journaling](journaling.md)
- [Accounting mapping](accounting-mapping.md)

# Reference

- [Crate reference](crates.md)
- [SQL storage schema](storage-schema.md)
- [Changelog](changelog.md)

# Decisions

- [Architecture decision records](adr/README.md)
  - [0001: Modified UTXO: value as signed
    postings](adr/0001-modified-utxo-signed-postings.md)
  - [0002: Saga commit pipeline](adr/0002-saga-commit-pipeline.md)
  - [0003: Dumb storage + durable saga
    recovery](adr/0003-dumb-storage-saga-recovery.md)
  - [0004: Account policies & overdraft
    model](adr/0004-account-policies-overdraft-model.md)
  - [0005: Intent API: movements vs.
    envelopes](adr/0005-intent-api-movements-vs-envelopes.md)
  - [0006: Reservation protocol & posting
    lifecycle](adr/0006-reservation-protocol-posting-lifecycle.md)
  - [0007: Reversal via compensating
    transfers](adr/0007-reversal-via-compensating-transfers.md)
  - [0008: Conformance-tested storage](adr/0008-conformance-tested-storage.md)
  - [0009: Monetary amounts as integer minor
    units](adr/0009-monetary-representation-integer-minor-units.md)
  - [0010: Derived event stream vs. transfer
    log](adr/0010-event-stream-vs-transfer-log.md)
  - [0011: Swappable integer backing for money, default
    i64](adr/0011-swappable-money-backing.md)
  - [0012: Subaccount dimension on account identity](adr/0012-subaccounts.md)
  - [0013: Journaling model: transfer as journal
    entry](adr/0013-journaling-model.md)
  - [0014: Inflight holds via per-destination holding
    accounts](adr/0014-inflight-holds-via-holding-accounts.md)
  - [0015: Fixed-width 20-character account
    code](adr/0015-fixed-width-account-code.md)
  - [0016: Immutable postings with active/reserved index
    tables](adr/0016-immutable-postings-index-tables.md)
  - [0017: Correctness-first storage: append-only value tables, disposable hot
    indexes](adr/0017-correctness-first-append-only-hot-indexes.md)
  - [0018: Collapse account policy into a single debit-must-not-exceed-credit
    flag](adr/0018-single-debit-must-not-exceed-credit-flag.md)
  - [0019: Cached balance projection via append-only cache
    points](adr/0019-cached-balance-projection.md)
  - [0020: Crash-safe account-version
    transitions](adr/0020-account-transition-recovery.md)
  - [0021: The commit-safety invariant and where each part is
    enforced](adr/0021-commit-safety-map.md)
  - [0022: Merge the active/reserved hot indexes into one `live_postings`
    table](adr/0022-merged-live-postings-hot-index.md)
  - [0023: Atomic storage commit, retiring the write-ahead saga and
    `legend`](adr/0023-atomic-storage-commit.md)
  - [0024: Native money columns, and exact summation in the
    database](adr/0024-native-money-columns.md)
  - [0025: One live set: retire the reservation protocol and the saga-era store
    primitives](adr/0025-one-live-set-no-reservations.md)
  - [0026: Let the public API speak the caller's
    vocabulary](adr/0026-public-api-vocabulary.md)
  - [0027: Value date, separate from commit time and inside the content
    address](adr/0027-value-date-separate-from-commit-time.md)
  - [0028: An amount carries its asset, and the ledger owns the asset
    registry](adr/0028-amount-carries-its-asset.md)
  - [0029: Stored amounts, and a public surface that never names
    `Cent`](adr/0029-stored-amounts-and-a-closed-money-surface.md)
  - [0030: An asset is named by its code, and the ledger mints its
    id](adr/0030-assets-named-by-code.md)
  - [0031: Every read is account scoped: no aggregate crosses
    accounts](adr/0031-every-read-is-account-scoped.md)
  - [0032: Compaction: fold an account's live postings into
    one](adr/0032-compaction-of-an-accounts-live-postings.md)
  - [0033: One verb for a transfer](adr/0033-one-transfer-verb.md)
  - [0034: An account with no floor mints its offset instead of selecting
    postings](adr/0034-mint-the-offset-for-an-unfloored-account.md)
  - [0035: A balance ceiling: credits must not exceed
    debits](adr/0035-a-balance-ceiling.md)
  - [ADR template](adr/template.md)
