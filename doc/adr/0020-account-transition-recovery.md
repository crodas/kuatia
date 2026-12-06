# Crash-safe account-version transitions

* Status: superseded by ADR-0023
* Authors: Cesar Rodas
* Date: 2026-07-18
* Targeted modules: `kuatia` (`ledger`), `kuatia-storage`, `kuatia-storage-sql`
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0003 made the commit path crash-safe. It used a write-ahead record with
tracked phases, and a `recover()` that rolls forward. The account lifecycle
transitions never got the same treatment, and those are `freeze`, `unfreeze` and
`close`.

Each one was an independent copy of the same shape. Load the account. Reject it
if it is closed. Append a new account version with the flag flipped. Then append
the lifecycle event.

The version append and the event append are two separate store writes, and they
share no transaction. So a crash between them left a durable version bump with
no event, and nothing repaired it. `recover()` closes exactly that window for
`store_transfer → append_event` on the commit path. For an account transition it
stayed open.

A second problem sat underneath the first. ADR-0010 made `append_event`
idempotent on a content key, but for `TransferCommitted` alone, keyed on the
transfer id. An account lifecycle event had no key, so `event_dedup_key`
returned `None` and a second append duplicated the row.

So a repair path that re-appends the event needs the event to gain a stable
identity first. Without one, a recovery cannot tell that something already wrote
the event from the case where it must write it now.

So how does a lifecycle transition become crash-safe? It must reuse the recovery
machinery that exists, and not add a parallel one.

## Decision Drivers

* **The same repair path, not a second one**: reuse the `SagaStore` write-ahead
  record and the `recover()` at startup that the commit engine has.
* **Idempotent in every crash window**: recovery must converge in each case. It
  can run before either write, between the two writes, or after both.
* **No duplicate event and no double version bump**: two roll-forwards of one
  transition must do nothing the second time.
* **Remove the three copies**: one transition primitive that takes the flag
  mutation as a parameter, and not three copies that are almost identical.
* **Storage stays simple** (ADR-0003): the store gains no method for a
  transition. It still appends a version and an event, and it follows
  instructions.

## Considered Options

#### Option 1: Wrap the two writes in one store transaction

Add a store method that appends the version and the event in one atomic step.

**Pros:**

* Good, because it needs no write-ahead record, and the gap cannot open.

**Cons:**

* Bad, because it brings back a monolithic store method that carries a guard,
  which is the exact thing ADR-0003 removed. The store then bundles domain steps
  into one transaction again.
* Bad, because it does not compose with the `recover()` that exists. The
  durability of a lifecycle change then diverges from the durability of a
  commit.

#### Option 2: Write-ahead record + idempotent roll-forward (reuse `recover()`)

Persist a `PendingTransition {next_account, event}` write-ahead record before
either write. Key it in the same `SagaStore` that holds a commit saga, under a
tagged `PendingRecord` enum.

`recover()` then rolls it forward in three steps. Append the version only when
it is not present yet. `append_account_version` needs `version == current+1`, so
a version check is the idempotency test. Re-append the event. Delete the record.

To make that re-append of the event idempotent, give the three transition events
a `version` field, and key `event_dedup_key` on `(account, version)`.

**Pros:**

* Good, because one recovery entry point handles both a commit saga and an
  account transition.
* Good, because it is idempotent in every window. The version check guards the
  append, and the `(account, version)` key collapses a duplicate event.
* Good, because storage stays simple. There is no new transition method.
* Good, because the three lifecycle methods collapse into one `transition`
  helper.

**Cons:**

* Bad, because it changes the event schema, by a new field. It also widens the
  type of the dedup key from `EnvelopeId` to a string.
* Bad, because the write-ahead blob format changes for a commit saga that is in
  flight. `PendingRecord::Envelope` now wraps it, so a saga that an older binary
  persisted does not deserialize after the upgrade. That is acceptable for a
  record that lives for one process lifetime.

## Decision Outcome

Chosen option: **Option 2**. It closes the gap by a reuse of ADR-0003's
machinery, rather than a contradiction of it. It keeps the store simple. It also
removes the three copies as a side effect.

Concretely:

* One `Ledger::transition(id, mutate, make_event)` holds the shared shape.
  `freeze`, `unfreeze` and `close` supply the flag mutation and the event alone.
  `close` puts its emptiness guard before the call. A closed account holds no
  live posting, so that order still surfaces `AccountAlreadyClosed` on a second
  close.
* The write-ahead record is a `PendingTransition {next, event}`, stored in the
  `SagaStore` under a tagged `PendingRecord::{Envelope, Transition}` so
  `recover()` dispatches by kind. The transition key is minted from the same
  generator as reservation ids, so it never collides with a commit saga's key.
* `recover()` rolls a transition forward through `complete_transition`. It
  appends the version if `current.version < next.version`. It re-appends the
  event, which is idempotent now. It deletes the record. It needs no tracked
  phase, which the commit saga does need, because each step is idempotent on its
  own.
* `LedgerEventKind::Account{Frozen,Unfrozen,Closed}` gain a `version` field
  (`#[serde(default)]`, so old event JSON still loads). `event_dedup_key`
  returns `Option<String>`: a transfer's lowercase-hex id (unchanged from what
  the SQL `dedup_key` column already holds, so no migration) or an account
  transition's `acct:{id}:{sub}:{version}`. `AccountCreated` keeps no key: it is
  not a version transition and is not re-driven.

### Positive Consequences

* The next `recover()` repairs a lifecycle transition that stopped at any point.
  That matches the guarantee of the commit path.
* A lifecycle event now records the account version it belongs to. So a reader
  can match the event stream (ADR-0010) against the account history.
* Three copies become one primitive.

### Negative Consequences

* The event schema changed, and so did the type of the dedup key. A downstream
  consumer that matches every event kind must account for the new field.
* A write-ahead blob that an in-flight commit saga wrote before this change does
  not deserialize after it. An in-flight record has no durability contract
  across versions, so this is a one-time cost that the record accepts.
* The create and then `append_event` in `create_account` has a gap of the same
  shape. It is not a version transition, so a later change covers it.

## Links

* Refines [ADR-0003](0003-dumb-storage-saga-recovery.md) (extends write-ahead +
  roll-forward recovery to account transitions).
* Refines [ADR-0010](0010-event-stream-vs-transfer-log.md) (generalizes the
  idempotent-event key from transfers to lifecycle transitions).
