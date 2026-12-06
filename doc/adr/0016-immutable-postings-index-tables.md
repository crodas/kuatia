# Immutable postings with active/reserved index tables

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-07-11
* Targeted modules: `kuatia-types` (`Posting`, `PostingState`,
  `PostingFilter`), `kuatia-storage` (`PostingStore`, `InMemoryStore`),
  `kuatia-storage-sql` (schema, migration 004), `kuatia` (`ledger`, `saga`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0006 gave every posting a mutable `status` column
(`Active → PendingInactive → Inactive`) plus a nullable `reservation` token,
both flipped in place with `UPDATE`. Consumed postings stayed in the table as
`Inactive` tombstones. That works, and it also makes the postings table a
mutate-in-place table. The commit path needs `UPDATE` rights on it. Any code
path that can issue an `UPDATE` can rewrite the value or the state of a
historical posting, and so can any compromised credential.

Every "what can this account spend" read also scans the full postings history,
filtered by a partial index on `status`. That set only grows.

The reservation protocol of ADR-0006 does not actually need the state to live on
the posting. It needs an atomic single-winner claim, durable recoverable
ownership, and primitives that return a count (ADR-0003). Can the ledger keep
those guarantees, and make a posting an append-only record that is written once
and never changed?

## Decision Drivers

* **Append-only integrity.** A posting is a fact about a committed transfer.
  Once written it must never change. That matches the append-only stance of
  ADR-0001 (value as immutable signed postings) and ADR-0007 (undo by
  compensation, never mutation). The postings table becomes the immutable
  record; the transfer + event logs already record every create and consume.
* **Least privilege / tamper surface.** If postings are insert-only, the role
  that commits transfers needs only `INSERT` on `postings`, never `UPDATE` or
  `DELETE`. No path can rewrite a historical row. Lifecycle churn is confined to
  small index tables that hold ids, not monetary values.
* **Read performance by segregation, not by partial index.** "Spendable" and
  "live" are hot reads. A scan of a history that grows, with a filter by
  `status`, puts a partial index over cold and hot rows together. Keep the
  working set in its own physically separate table instead. The index is the
  table.
* **Preserve ADR-0006 semantics.** Unconditional, lock-free double-spend safety;
  durable ownership that survives the multi-step saga and a crash; expressible
  as atomic dumb-storage instructions that return a count (ADR-0003).

## Considered Options

#### Option 1: Keep ADR-0006 (mutable `status` column + partial index)

Leave postings as a mutate-in-place table with `status` + `reservation`.

**Pros:**

* Good, because a posting's state is co-located with its data (one row, no
  join).
* Good, because it is already implemented and conformance-tested.

**Cons:**

* Bad, because the commit path needs `UPDATE` on the table that carries the
  value. A bug or a compromised credential can then rewrite historical postings.
* Bad, because spendable/live reads scan the full history, which grows forever,
  filtered by `status`. The hot working set is never physically separated from
  the cold tombstones.
* Bad, because the postings table is not append-only, at odds with
  ADR-0001/0007.

#### Option 2: Single active table, reservation only in the write-ahead record

Delete a posting id from a single `active_postings` table to reserve it; keep
the reservation solely in the saga's write-ahead `PendingSaga` blob (ADR-0003).

**Pros:**

* Good, because the schema is minimal (one index table).

**Cons:**

* Bad, because reserved (in-flight) postings are no longer observable in
  storage. So balance (`Active + Reserved`) and `close` (blocks on live) change
  behavior, and recovery cannot read "reserved by rid" from a row.
* Bad, because it silently alters the observable semantics ADR-0006 fixed.

#### Option 3: Immutable postings + two id-only index tables

`postings` becomes insert-only and immutable:
`(transfer_id, idx, owner, subaccount, asset, value)`, no `status`, no
`reservation`. Two index tables hold only ids: `active_postings` (membership =
spendable) and `reserved_postings` (`(id, reservation)`, membership = claimed by
a saga). A posting's state is derived from membership: in active → `Active`, in
reserved → `Reserved(rid)`, in neither → `Spent`. Every transition is an
insert/delete on an index table; the posting row never changes:

* Create (finalize): `INSERT` into `postings`, then `INSERT` id into
  `active_postings`.
* Reserve: `DELETE` id from `active_postings`; if it removed a row, `INSERT` id
  + rid into `reserved_postings`. The delete-returns-one is the atomic
    single-winner claim.
* Consume (finalize): `DELETE` id from `reserved_postings` where reservation =
  rid. The posting stays in `postings` forever, now in neither index = spent.
* Release (compensation): `DELETE` from `reserved_postings`, `INSERT` back into
  `active_postings`.

**Pros:**

* Good, because `postings` is append-only. The commit role needs only `INSERT`
  on it; no code path or credential can rewrite a historical posting. The
  immutable table is the audit trail, with history also reconstructable from the
  transfer + event logs.
* Good, because the active and reserved working sets are physically separate,
  small, and id-only. Spendable/live reads hit a dedicated table and scan no
  history behind a partial index.
* Good, because reservation is still a single atomic claim. The delete-CAS picks
  one winner, and the loser sees zero rows. Ownership is still durable and
  observable, because `reserved_postings.reservation` records who holds a
  posting. So recovery and finalize target only their own rows, exactly as in
  ADR-0006.
* Good, because it stays within dumb storage. Each primitive is one conditional
  insert or delete that returns an affected-row count, and the saga interprets
  it (ADR-0003).
* Good, because balance (`Active ∪ Reserved`) and `close` (blocks on any live)
  keep their exact prior semantics. Index membership now expresses them, and not
  a `status` filter.

**Cons:**

* Bad, because the state of a posting is no longer co-located with its data. A
  read of the state is a membership probe across two tables
  (`get_posting_states`), and three tables replace one.
* Bad, because a consume of an already-spent posting no longer surfaces as a
  plan-time validation error. A spent posting is simply absent from the indexes.
  So the abort moves to the reserve claim / finalize guard, with the same safety
  and a different surface.
* Bad, because the schema change is forward-only (migration 004 rebuilds
  `postings` without the `status`/`reservation` columns).

## Decision Outcome

Chosen option: **Option 3, immutable postings with active/reserved index
tables**. It keeps every guarantee of ADR-0006: lock-free double-spend safety,
durable recoverable ownership, and primitives that return a count. It also makes
the table that carries the value append-only.

That buys least-privilege security. The commit role needs no `UPDATE` on
postings, so historical rows are tamper-evident by construction. It also buys
read performance by segregation. The hot active/reserved working set lives in
its own id-only tables, and not behind a partial index over a history that grows
forever.

This supersedes the storage representation of ADR-0006. The reservation protocol
of ADR-0006 stands; only its physical encoding changes, from an in-place
`status` transition to index-table membership.

### Positive Consequences

* `postings` is insert-only: grant `INSERT`, withhold `UPDATE`/`DELETE`.
* Reserve is `DELETE FROM active_postings` as the concurrency gate; the saga
  reads the affected-row count to know it won (ADR-0003).
* Recovery still tells three states apart. "reserved by this saga" is a row
  present in `reserved_postings` with our rid. "spent" is absent from both
  indexes, and "taken by another" is reserved by a different rid. That
  distinction is what makes phase-tracked roll-forward safe.
* The immutable postings table and the append-only logs can be archived or
  pruned independently of the live working set. That partly answers the deferred
  retention question (README "Recommended future ADRs").

### Negative Consequences

* A read of the state of a posting is a probe across `active_postings` /
  `reserved_postings` / `postings`, and not one column.
* Three tables instead of one; ports of the store must keep the reserve claim
  (delete-from-active + insert-into-reserved) atomic.
* No `Inactive` tombstone. The state of a spent posting is "present in
  `postings`, absent from the indexes". A consumer that reads per-posting state
  uses the derived `PostingState`, and not a stored column.

## Links

* Supersedes the storage representation of
  [ADR-0006](0006-reservation-protocol-posting-lifecycle.md) (the reservation
  protocol itself is unchanged).
* Builds on [ADR-0001](0001-modified-utxo-signed-postings.md) (immutable signed
  postings) and the dumb-storage recovery of
  [ADR-0003](0003-dumb-storage-saga-recovery.md).
* Extended by the conformance suite of
  [ADR-0008](0008-conformance-tested-storage.md) (membership-based transition
  tests).
* Background: [architecture.md](../architecture.md) ("Posting Lifecycle").
