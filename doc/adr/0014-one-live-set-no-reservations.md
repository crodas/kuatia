# One live set: retire the reservation protocol and the saga-era store primitives

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-11-21
* Targeted modules: `kuatia-types` (`PostingState`, `PostingFilter`, `ids`),
  `kuatia-storage` (`Store`, `InMemoryStore`), `kuatia-storage-sql`,
  `kuatia` (`workflow`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0012 made a commit one store transaction and deleted the write-ahead saga.
It left behind the data model that the saga had needed. A posting could be
`Active`, or `Reserved` by a `ReservationId`, or `Spent`.

Six `Store` methods also stayed as single-update primitives: `reserve_postings`,
`release_postings`, `deactivate_postings`, `insert_postings`,
`append_account_version` and `store_transfer`. The commit transaction now does
their work inline.

Nothing called them. Both backends wrote the unreserved side of the column into
every commit statement, so nothing could reach `Reserved`. One route remained: a
test could reach through `Ledger::store()` and create one. ADR-0012 said as much
and left the removal to a later record.

That leftover had three costs.

`Ledger::store()` returns the whole trait, so the primitives were a public route
to spend a posting or to append an account version. That route skipped the
guards the commit transaction enforces, which are double-spend, freeze and
close, and overdraft.

Each primitive cost two backend implementations, plus a block of conformance
tests that pinned a contract with no caller.

And `Live`, which was `Active ∪ Reserved`, and `Active` had become two names for
the same rows. So code chose between them by habit and not by what they say.

## Decision Drivers

* A guard is not a guard when a public API can go around it.
* One concept must have one name. The `live_postings` table, the `live_balance`
  aggregate and `has_live_postings` all said "live" already.
* A backend author must implement only what the ledger calls.
* Conformance tests are worth more when they exercise the path production takes.

## Considered Options

#### Keep the reservation vocabulary as dead but harmless

Leave the types and the primitives in place, and fix the documentation alone.

**Pros:**

* No API break, no migration.

**Cons:**

* Bad, because the bypass through `Ledger::store()` stays open.
* Bad, because the next reader has to find out by experiment that `Reserved`
  cannot happen. The schema also keeps a column that nothing writes.

#### Keep `PostingState::Reserved` for a future hold feature

Keep the state, on the theory that a durable hold will want it.

**Pros:**

* Good, because a later hold feature then needs no new migration.

**Cons:**

* Bad, because a hold exists already and does not use the state. ADR-0008
  implements a hold as a per-destination holding subaccount, exactly so that a
  hold is an ordinary balance rather than a lifecycle state.
* Bad, because it keeps a variant that nothing can reach, inside a public enum.
  Every backend and every reader must still account for it.

#### Retire the reservation protocol entirely (chosen)

Collapse `PostingState` to `Live | Spent | Missing`, and `PostingFilter` to
`Live | All`. Delete `ReservationId`, `TransitionId` and the id generator behind
them. Delete the six primitives. Drop `live_postings.reservation`. Seed the
conformance suite through `commit_envelope`.

**Pros:**

* Good, because the liveness of a posting becomes one fact. It is in
  `live_postings`, or it is spent.
* Good, because the atomic commit is the only posting write that a backend has.
  So no caller can leave half a transfer applied.
* Good, because the conformance suite now proves the commit path, and not an
  imitation of it that someone wrote by hand.

**Cons:**

* Bad, because it breaks `Store` for any backend outside this tree. It also
  changes the serde representation of `PostingState`.
* Bad, because a seed in the suite now needs the accounts it references to
  exist. The `insert_postings` that this record removes did not need them.

## Decision Outcome

Chosen option: retire the reservation protocol entirely. The middle state had no
producer and no consumer, and no feature waited on it. To keep it was to keep a
documented route around the commit guards.

`TransitionId` went with it. Nothing outside its own definition had ever
referenced it.

The `kuatia::saga` module becomes `kuatia::workflow`, and `run_movements`
becomes `run_transfers`, which takes the transfers themselves. The unwind it
does across transfers, in last-in-first-out order, is real behaviour.
Atomicity of one transfer does not give that. So only the name and the inputs
change.

Its own `Movement` type had shadowed `kuatia_types::Movement`, and that type
means something else.

### Positive Consequences

* `PostingState` has no variant that nothing can reach, and the SQL state probe
  reads one column fewer.
* The in-memory backend holds one live map rather than two. So its commit has no
  claim across two maps to keep atomic.
* Migration `012_drop_reservation` releases any row that still carried a token.
  Nothing ever consumed that row, so it always counted toward the balance. The
  saga that owned the token no longer exists to finalize it or release it.

### Negative Consequences

* This breaks an out-of-tree `Store` implementation. It also breaks any code
  that matches on `PostingState::Active`, or that persists its serde form.
* `close_rejects_reserved_postings` asserted a state that has no representation
  now, so it is gone. In its place is the half of the close guard that no test
  covered: an account whose postings are all spent can close.

## Links

* Follows [ADR-0012](0012-atomic-storage-commit.md), which made the commit
  atomic and deferred this removal.
* Supersedes the reservation protocol, which gave a posting a middle state
  between live and spent.
* Supersedes the merged live-posting table, whose `reservation` column that
  middle state needed. One live set replaces both.
* Amends [ADR-0003](0003-conformance-tested-storage.md). The suite seeds through
  the commit path and not through a write primitive.
* A hold is unaffected. [ADR-0008](0008-inflight-holds-via-holding-accounts.md)
  uses a holding subaccount and never a reserved posting.
