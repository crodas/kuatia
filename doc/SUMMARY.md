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
  - [The balance bounds](examples/overdraft.md)
  - [A Bitcoin exchange](examples/exchange.md)
  - [Retail point of sale](examples/retail.md)
  - [Runnable programs](examples/runnable.md)

# Accounting

- [How double entry works](double-entry.md)
- [Journaling](journaling.md)
- [Accounting mapping](accounting-mapping.md)

# Reference

- [Crate reference](crates.md)
- [The audit walk](verify.md)
- [Performance](performance.md)
- [SQL storage schema](storage-schema.md)
- [Changelog](changelog.md)

# Decisions

- [Architecture decision records](adr/README.md)
  - [0001: Intent API: movements vs.
    envelopes](adr/0001-intent-api-movements-vs-envelopes.md)
  - [0002: Reversal via compensating
    transfers](adr/0002-reversal-via-compensating-transfers.md)
  - [0003: Conformance-tested storage](adr/0003-conformance-tested-storage.md)
  - [0004: Monetary amounts as integer minor
    units](adr/0004-monetary-representation-integer-minor-units.md)
  - [0005: Derived event stream vs. transfer
    log](adr/0005-event-stream-vs-transfer-log.md)
  - [0006: Swappable integer backing for money, default
    i64](adr/0006-swappable-money-backing.md)
  - [0007: Subaccount dimension on account identity](adr/0007-subaccounts.md)
  - [0008: Journaling model: transfer as journal
    entry](adr/0008-journaling-model.md)
  - [0009: Inflight holds via per-destination holding
    accounts](adr/0009-inflight-holds-via-holding-accounts.md)
  - [0010: Fixed-width 20-character account
    code](adr/0010-fixed-width-account-code.md)
  - [0011: Correctness-first storage: append-only value tables, disposable hot
    indexes](adr/0011-correctness-first-append-only-hot-indexes.md)
  - [0012: Collapse account policy into a single debit-must-not-exceed-credit
    flag](adr/0012-single-debit-must-not-exceed-credit-flag.md)
  - [0013: Cached balance projection via append-only cache
    points](adr/0013-cached-balance-projection.md)
  - [0014: The commit-safety invariant and where each part is
    enforced](adr/0014-commit-safety-map.md)
  - [0015: Atomic storage commit, and the end of the write-ahead saga and
    `legend`](adr/0015-atomic-storage-commit.md)
  - [0016: Native money columns, and exact summation in the
    database](adr/0016-native-money-columns.md)
  - [0017: One live set: retire the reservation protocol and the saga-era store
    primitives](adr/0017-one-live-set-no-reservations.md)
  - [0018: Let the public API speak the caller's
    vocabulary](adr/0018-public-api-vocabulary.md)
  - [0019: Value date, separate from commit time and inside the content
    address](adr/0019-value-date-separate-from-commit-time.md)
  - [0020: An amount carries its asset, and the ledger owns the asset
    registry](adr/0020-amount-carries-its-asset.md)
  - [0021: Stored amounts, and a public surface that never names
    `Cent`](adr/0021-stored-amounts-and-a-closed-money-surface.md)
  - [0022: An asset is named by its code, and the ledger mints its
    id](adr/0022-assets-named-by-code.md)
  - [0023: Every read is account scoped: no aggregate crosses
    accounts](adr/0023-every-read-is-account-scoped.md)
  - [0024: Compaction: fold an account's live postings into
    one](adr/0024-compaction-of-an-accounts-live-postings.md)
  - [0025: One verb for a transfer](adr/0025-one-transfer-verb.md)
  - [0026: An account with no floor mints its offset and selects no
    posting](adr/0026-mint-the-offset-for-an-unfloored-account.md)
  - [0027: A balance ceiling: credits must not exceed
    debits](adr/0027-a-balance-ceiling.md)
  - [0028: One commit sequence over a store
    transaction](adr/0028-one-commit-sequence-over-a-store-transaction.md)
  - [0029: An atomic batch of transfers, applied in
    order](adr/0029-an-atomic-batch-of-transfers.md)
  - [0030: The side of a posting is a type, not a
    sign](adr/0030-the-side-of-a-posting-is-a-type.md)
  - [0031: An account declares the side it normally stands
    on](adr/0031-an-account-declares-its-normal-side.md)
  - [0032: The turnover of an account, beside its
    balance](adr/0032-the-turnover-of-an-account.md)
  - [0033: A clearing account nets to
    zero](adr/0033-a-clearing-account-nets-to-zero.md)
  - [0034: A report of independent
    commits](adr/0034-a-report-of-independent-commits.md)
  - [0035: The metadata of an account can
    change](adr/0035-the-metadata-of-an-account-can-change.md)
  - [0036: The error enums are closed to exhaustive
    matching](adr/0036-the-error-enums-are-closed.md)
  - [0037: A caller-supplied commit time, for an
    import](adr/0037-a-caller-supplied-commit-time.md)
  - [0038: The audit walk, and the one read that crosses every
    account](adr/0038-the-audit-walk.md)
  - [0039: The read consistency model,
    stated](adr/0039-the-read-consistency-model.md)
  - [0040: A settlement of an inflight is one
    transaction](adr/0040-a-settlement-is-one-transaction.md)
  - [0041: Every cost claim carries a
    figure](adr/0041-every-cost-claim-carries-a-figure.md)
  - [0042: Fault injection, with the audit walk as the
    oracle](adr/0042-fault-injection-with-the-walk-as-the-oracle.md)
  - [0043: An exact split by weight, in the pure
    core](adr/0043-an-exact-split-by-weight.md)
  - [ADR template](adr/template.md)
