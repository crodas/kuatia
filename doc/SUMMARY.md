# Summary

[Kuatia](README.md) [Glossary](glossary.md)

# Concepts

- [Architecture](architecture.md)
- [Accounts](accounts.md)
- [Transfers](transfers.md)
- [Pending states](pending-states.md)
- [Inflight holds](inflight.md)

# Examples

- [Beside TigerBeetle and Formance](comparison.md)
- [Examples](examples/README.md)
  - [The balance bounds](examples/overdraft.md)
  - [A Bitcoin exchange](examples/exchange.md)
  - [An exchange on a credit line](examples/credit-line.md)
  - [A term loan](examples/loan.md)
  - [A credit card](examples/credit-card.md)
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
  - [0001: Intent API: movements and transfers over raw
    envelopes](adr/0001-intent-api-movements-vs-envelopes.md)
  - [0002: Reversal via compensating transfers, not
    deletion](adr/0002-reversal-via-compensating-transfers.md)
  - [0003: Conformance-tested storage with an in-memory
    reference](adr/0003-conformance-tested-storage.md)
  - [0004: Monetary amounts as integer minor units, scale outside the
    value](adr/0004-monetary-representation-integer-minor-units.md)
  - [0005: A derived event stream alongside the transfer
    log](adr/0005-event-stream-vs-transfer-log.md)
  - [0006: Swappable integer backing for monetary amounts, default
    i64](adr/0006-swappable-money-backing.md)
  - [0007: Extend account identity with a subaccount
    dimension](adr/0007-subaccounts.md)
  - [0008: Inflight holds via per-destination holding
    accounts](adr/0008-inflight-holds-via-holding-accounts.md)
  - [0009: Shorten the account code to a fixed 20
    characters](adr/0009-fixed-width-account-code.md)
  - [0010: Correctness-first storage: append-only value tables, disposable hot
    indexes](adr/0010-correctness-first-append-only-hot-indexes.md)
  - [0011: Cached balance projection maintained by a projection
    service](adr/0011-cached-balance-projection.md)
  - [0012: Atomic storage commit, and the end of the write-ahead saga and
    `legend`](adr/0012-atomic-storage-commit.md)
  - [0013: Native money columns, and exact summation in the
    database](adr/0013-native-money-columns.md)
  - [0014: One live set: retire the reservation protocol and the saga-era store
    primitives](adr/0014-one-live-set-no-reservations.md)
  - [0015: Let the public API speak the caller's
    vocabulary](adr/0015-public-api-vocabulary.md)
  - [0016: Value date, separate from commit time and inside the content
    address](adr/0016-value-date-separate-from-commit-time.md)
  - [0017: An amount carries its asset, and the ledger owns the asset
    registry](adr/0017-amount-carries-its-asset.md)
  - [0018: Stored amounts, and a public surface that never names
    `Cent`](adr/0018-stored-amounts-and-a-closed-money-surface.md)
  - [0019: An asset is named by its code, and the ledger mints its
    id](adr/0019-assets-named-by-code.md)
  - [0020: Every read is account scoped: no aggregate crosses
    accounts](adr/0020-every-read-is-account-scoped.md)
  - [0021: Compaction: fold an account's live postings into
    one](adr/0021-compaction-of-an-accounts-live-postings.md)
  - [0022: One verb for a transfer](adr/0022-one-transfer-verb.md)
  - [0023: One commit sequence over a store
    transaction](adr/0023-one-commit-sequence-over-a-store-transaction.md)
  - [0024: An atomic batch of transfers, applied in
    order](adr/0024-an-atomic-batch-of-transfers.md)
  - [0025: An account declares the side it normally stands
    on](adr/0025-an-account-declares-its-normal-side.md)
  - [0026: The turnover of an account, beside its
    balance](adr/0026-the-turnover-of-an-account.md)
  - [0027: A report of independent
    commits](adr/0027-a-report-of-independent-commits.md)
  - [0028: The metadata of an account can
    change](adr/0028-the-metadata-of-an-account-can-change.md)
  - [0029: The error enums are closed to exhaustive
    matching](adr/0029-the-error-enums-are-closed.md)
  - [0030: A caller-supplied commit time, for an
    import](adr/0030-a-caller-supplied-commit-time.md)
  - [0031: The audit walk, and the one read that crosses every
    account](adr/0031-the-audit-walk.md)
  - [0032: A settlement of an inflight is one
    transaction](adr/0032-a-settlement-is-one-transaction.md)
  - [0033: An exact split by weight, in the pure
    core](adr/0033-an-exact-split-by-weight.md)
  - [0034: Every account selects, and a bound is a rule about a
    leg](adr/0034-a-bound-is-a-rule-about-a-leg.md)
  - [0035: An amount carries its direction, as a field and not a
    sign](adr/0035-an-amount-carries-its-direction.md)
  - [0036: A store read answers a set, never one
    key](adr/0036-a-store-read-answers-a-set.md)
  - [0037: A selection read answers a covering prefix of one
    side](adr/0037-a-selection-read-answers-a-covering-prefix.md)
  - [0038: A money column is a magnitude, and a direction column names its
    side](adr/0038-a-money-column-is-a-magnitude.md)
  - [0039: A reversal records its flow, and the gross of a reversal is its
    net](adr/0039-a-reversal-records-its-flow.md)
  - [0040: The ledger records no normal
    side](adr/0040-the-ledger-records-no-normal-side.md)
  - [ADR template](adr/template.md)
