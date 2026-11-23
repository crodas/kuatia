# One live set: retire the reservation protocol and the saga-era store primitives

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-11-21
* Targeted modules: `kuatia-types` (`PostingState`, `PostingFilter`, `ids`),
  `kuatia-storage` (`Store`, `InMemoryStore`), `kuatia-storage-sql`,
  `kuatia` (`workflow`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0023 made a commit one store transaction and deleted the write-ahead saga, but left the data model that saga had needed. A posting could be `Active`, `Reserved` by a `ReservationId`, or `Spent`, and six `Store` methods (`reserve_postings`, `release_postings`, `deactivate_postings`, `insert_postings`, `append_account_version`, `store_transfer`) remained as single-update primitives whose work the commit transaction now does inline.

Nothing called them. Both backends hard-coded the unreserved side of the column in every commit statement, so `Reserved` was unreachable: the only way to observe one was for a test to reach through `Ledger::store()` and create it. ADR-0023 said as much and deferred the removal to a follow-up.

That leftover had three costs. `Ledger::store()` returns the whole trait, so the primitives were a public route to spend a posting or append an account version while skipping the double-spend, freeze/close and overdraft guards the commit transaction enforces. Each cost two backend implementations plus a block of conformance tests that pinned a contract with no caller. And `Live` (`Active ∪ Reserved`) and `Active` had become two names for the same rows, so code chose between them by habit rather than meaning.

## Decision Drivers

* A guard that can be bypassed by a public API is not a guard.
* One concept should have one name. The `live_postings` table, the `live_balance` aggregate and `has_live_postings` all already said "live".
* A backend author should have to implement only what the ledger calls.
* Conformance tests are worth more when they exercise the path production takes.

## Considered Options

#### Keep the reservation vocabulary as dead but harmless

Leave the types and primitives in place and only fix the documentation.

**Pros:**

* No API break, no migration.

**Cons:**

* Bad, because the bypass through `Ledger::store()` stays open.
* Bad, because the next reader has to discover empirically that `Reserved` cannot happen, and the schema keeps a column that nothing writes.

#### Keep `PostingState::Reserved` for a future hold feature

Retain the state on the theory that durable holds will want it.

**Pros:**

* Good, because a later hold feature would not need a new migration.

**Cons:**

* Bad, because holds already exist and do not use it. ADR-0014 implements them as per-destination holding subaccounts, precisely so a hold is an ordinary balance rather than a lifecycle state.
* Bad, because it keeps an unreachable variant in a public enum that every backend and every reader must account for.

#### Retire the reservation protocol entirely (chosen)

Collapse `PostingState` to `Live | Spent | Missing` and `PostingFilter` to `Live | All`, delete `ReservationId`, `TransitionId` and the id generator behind them, delete the six primitives, drop `live_postings.reservation`, and seed the conformance suite through `commit_envelope`.

**Pros:**

* Good, because a posting's liveness becomes one fact: it is in `live_postings` or it is spent.
* Good, because the atomic commit is the only posting write a backend has, so no caller can leave half a transfer applied.
* Good, because the conformance suite now proves the commit path rather than a hand-rolled imitation of it.

**Cons:**

* Bad, because it breaks `Store` for any out-of-tree backend, and changes the serde representation of `PostingState`.
* Bad, because the suite's seeds now require the accounts they reference to exist, which the removed `insert_postings` did not.

## Decision Outcome

Chosen option: retire the reservation protocol entirely. The middle state had no producer, no consumer and no feature waiting on it, and keeping it left a documented bypass of the commit guards.

`TransitionId` went with it, having never been referenced outside its own definition.

The `kuatia::saga` module is renamed to `kuatia::workflow` and `run_movements` to `run_transfers`, taking the transfers themselves. The cross-transfer LIFO unwind it performs is real behaviour that single-transfer atomicity does not provide, so only the name and the inputs change; its own `Movement` type had shadowed `kuatia_types::Movement`, which means something else.

### Positive Consequences

* `PostingState` has no unreachable variant, and the SQL state probe reads one column fewer.
* The in-memory backend holds one live map instead of two, so its commit has no cross-map claim to keep atomic.
* Migration `012_drop_reservation` releases any row that still carried a token. That row was never consumed, so it always counted toward the balance, and the saga that owned the token no longer exists to finalize or release it.

### Negative Consequences

* Breaking for out-of-tree `Store` implementors and for anyone matching on `PostingState::Active` or persisting its serde form.
* `close_rejects_reserved_postings` asserted a state that is no longer representable and is gone. It is replaced by the half of the close guard that was untested: an account whose postings have all been spent can be closed.

## Links

* Follows [ADR-0023](0023-atomic-storage-commit.md), which made the commit atomic and deferred this removal.
* Supersedes [ADR-0006](0006-reservation-protocol-posting-lifecycle.md), the reservation protocol itself.
* Supersedes the `reservation` column of [ADR-0022](0022-merged-live-postings-hot-index.md).
* Amends [ADR-0008](0008-conformance-tested-storage.md): the suite seeds through the commit path, not through write primitives.
* Holds are unaffected: [ADR-0014](0014-inflight-holds-via-holding-accounts.md) uses holding subaccounts, never reserved postings.
