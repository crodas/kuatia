# The error enums are closed to exhaustive matching

> Revised by [ADR-0035](0035-an-amount-carries-its-direction.md). `PostingError`
> is gone from the table below, and `Side` is `Direction`. The rule holds: an
> error enum is closed and a domain enum is open.

* Status: accepted (amended by ADR-0035)
* Authors: Cesar Rodas
* Date: 2026-12-16
* Targeted modules: `kuatia-money`, `kuatia-types`, `kuatia-core`,
  `kuatia-storage`, `kuatia` (the error types of each)
* Associated tickets/PRs: N/A

## Context and Problem Statement

A caller that matches an error of this library exhaustively breaks on every
release that finds a new way to refuse.

No enum in the tree carries `#[non_exhaustive]`. `LedgerError` gained
`EmptyBatch`, `BatchTooLarge` and `BatchRejected` in the batch cycle
([ADR-0024](0024-an-atomic-batch-of-transfers.md)) and
`InflightMetadataIsFixed` in the metadata cycle
([ADR-0028](0028-the-metadata-of-an-account-can-change.md)).
`ValidationError` gained `TooManyCreatedPostings` and the three balance-bound
rejections. Each of those is a breaking change for a caller with no wildcard
arm, and each one arrived in a separate release.

The cost is paid per release rather than once. A ledger finds new ways to refuse
for as long as it is developed, so the rate does not fall.

## Decision Drivers

* A caller must rewrite its match arms one time, and not one time per release.
* The workspace must keep its own exhaustiveness check. A missing arm inside a
  crate is a compile error that is worth having, because it forces a `Display`
  message for every new variant.
* The attribute costs another breaking release after a tag, so it belongs in a
  cycle that is already breaking.
* An enum that cannot grow must not carry it. The attribute would then ask
  every caller for a dead arm.

## Considered Options

#### Option 1: Leave every enum open

**Pros:**

* Good, because a caller gets a compile error that names each new rejection,
  which is information it may want.

**Cons:**

* Bad, because that information arrives as a breaking release every time. A
  caller that wants it can match exhaustively on its own side with a `_` arm it
  writes deliberately.

#### Option 2: Apply the attribute to every public enum

**Pros:**

* Good, because the rule is simple to state and to follow.

**Cons:**

* Bad, because eight match sites inside the workspace break, and four of them
  have no sensible fallback. `map_rejection` at
  `crates/kuatia/src/ledger/commit.rs` turns a `CommitRejection` into a
  `LedgerError` by value, and no `LedgerError` variant means "the store refused
  for a reason this version cannot name". `filter_source` in the SQL backend
  returns a table name, and a wildcard has none to give.
* Bad, because `Side`, `PostingState`, `PostingFilter` and `InflightState` are
  closed domain concepts. Double entry has two sides, and a posting is live or
  spent. A wildcard arm there is dead code that a reader must still consider.

#### Option 3: Apply it to the error enums that break no match site

**Pros:**

* Good, because it covers every type a caller actually matches defensively:
  the top-level `LedgerError`, the `ValidationError` it wraps, and the
  `StoreError` beneath both.
* Good, because nothing in the workspace changes. Every `Display` and
  `Error::source` impl lives in the same crate as its enum, so each keeps its
  compile check.

**Cons:**

* Bad, because the rule is "error enums, except three", and the exception needs
  this record to explain it.

## Decision Outcome

Chosen option: "Option 3".

These seven carry the attribute:

| Enum | Crate |
|---|---|
| `LedgerError` | `kuatia` |
| `ValidationError` | `kuatia-core` |
| `StoreError` | `kuatia-storage` |
| `PostingError` | `kuatia-types` |
| `AmountError` | `kuatia-types` |
| `InvalidDate` | `kuatia-types` |
| `ParseDecimalError` | `kuatia-money` |

Nothing in the workspace needed a new arm. The integration tests and the
examples are downstream crates, and each already ends its matches in
`other => panic!(..)` or `Err(other) =>`. `store_tests` is a `pub mod` and not
a `#[cfg(test)]` module, so it compiles in-crate and keeps exhaustive matching.

**Three error enums stay open.** `BatchOverlayError`, `ResolveError` and
`TransferError` are each matched exhaustively by a `From` impl in
`crates/kuatia/src/error.rs`. A wildcard arm there must produce a `LedgerError`,
and no variant of it stands for an unnamed source error. Adding one only to be
a fallback is worse than leaving three conversion sources open, because a
caller never matches them: it matches the `LedgerError` they convert into, and
that one is closed.

**The store outcome enums stay open.** `CommitOutcome`, `BatchOutcome`,
`CommitRejection`, `TransitionOutcome` and `TransitionRejection` are a closed
protocol between the ledger and its store, within one workspace. The ledger
must handle every rejection its store can produce, and the compile error is how
that stays true.

**`LedgerEventKind` stays open for now.** It is the one remaining candidate with
a real case: an event taxonomy grows, and a subscriber reads it. It would break
`event_dto` in `kuatia-dashboard`, where a wildcard is cheap. It is left for a
record of its own rather than folded in here.

**The closed domain concepts stay open permanently.** `Side`, `PostingState`,
`PostingFilter` and `InflightState` enumerate a fixed domain. A new variant
there would be a change to the model and not an addition to a list.

### Positive Consequences

* A caller writes its wildcard arm one time. Every later rejection reaches it
  through that arm rather than through a failed build.
* A new rejection is no longer a reason to hold a release.

### Negative Consequences

* A caller loses the compile error that named each new rejection. A caller that
  wants it must now compare the changelog against its own match.
* The rule carries three exceptions, which only this record explains.

## Links

* Follows the variants added by
  [ADR-0024](0024-an-atomic-batch-of-transfers.md), the clearing rule,
  [ADR-0027](0027-a-report-of-independent-commits.md) and
  [ADR-0028](0028-the-metadata-of-an-account-can-change.md).