# Merge the active/reserved hot indexes into one `live_postings` table

* Status: accepted (`reservation` column superseded by ADR-0025)
* Authors: Cesar Rodas
* Date: 2026-08-01
* Targeted modules: `kuatia-storage-sql` (schema, migration 008,
  `PostingStore`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0016 and ADR-0017 split the live state of a posting across two disposable
hot tables. Membership of `active_postings` means spendable. Membership of
`reserved_postings`, plus the `reservation` column, means a saga claimed it.

So a "live" read, which is `Active ∪ Reserved`, has no single table to hit.
`compute_balance` and `has_live_postings` both need that read, and the SQL
backend expresses it as a `UNION ALL` over the two tables.

A reserve and a release move a row between the two tables, by a `DELETE` from
one and an `INSERT` into the other. `get_posting_states` probes three tables.

Only the SQL encoding forces the `UNION ALL`. No correctness guarantee needs the
two-table split. The reservation protocol of ADR-0006 needs an atomic
single-winner claim, durable ownership that something can observe, and
primitives that return a count. None of those depend on the number of physical
tables.

So can the live set live in one table, and the `UNION ALL` disappear, with those
guarantees intact?

## Decision Drivers

* **Query clarity and read performance.** The live and spendable reads are hot,
  because `compute_balance` runs once per commit inside the finalize validation
  loader. One table scan is simpler to reason about, and simpler to index, than
  a `UNION ALL`.
* **Keep every guarantee of ADR-0006 and ADR-0016.** These are the guarantees:
  - Unconditional double-spend safety, with no lock.
  - Reservation ownership that is durable, observable and recoverable.
  - Atomic simple-storage primitives that return a count (ADR-0003).
  - A balance over `Active ∪ Reserved`.
  - An append-only value table.
* **Keep the source of truth append-only (ADR-0017).** `postings` is the
  immutable record. It must stay INSERT-only, and the audit trail is what a
  rebuild reads. Any change must touch a disposable hot table alone.

## Considered Options

#### Option 1: Keep two hot tables (ADR-0016/0017)

Keep `active_postings` and `reserved_postings`. A live read goes through a
`UNION ALL`. A reserve is a `DELETE` from the active table and an `INSERT` into
the reserved one.

**Pros:**

* Good, because the whole write path on a hot table is an `INSERT` and a
  `DELETE`. So a grant can withhold `UPDATE` on those tables too.
* Good, because it is already implemented and conformance-tested.

**Cons:**

* Bad, because a live read has no single table and is a `UNION ALL`.
* Bad, because a reserve and a release each move a row in two statements, and
  `get_posting_states` probes three tables.

#### Option 2: One `live_postings` table with a nullable `reservation`

Merge the two hot tables into one,
`live_postings (transfer_id, idx, owner, subaccount, asset, value, reservation)`.
A NULL `reservation` means Active. A set one means Reserved by that id.

The ledger still derives the state from membership plus the column. Present with
NULL is `Active`. Present with `= rid` is `Reserved(rid)`. Absent from
`live_postings` but present in `postings` is `Spent`. Absent from both is
`Missing`.

The primitives become:

* Live read: `SELECT ... FROM live_postings WHERE owner/subaccount/asset` (no
  `UNION`). Active = `... AND reservation IS NULL`, Reserved =
  `... AND reservation IS NOT NULL`.
* Reserve:
  `UPDATE live_postings SET reservation = $rid WHERE <ids> AND reservation IS NULL`.
  The `IS NULL` guard is the atomic single-winner claim. Two concurrent reserves
  serialize on the row lock, and the second one's predicate no longer matches,
  so it affects 0 rows. That is one statement.
* Release:
  `UPDATE live_postings SET reservation = NULL WHERE <ids> AND reservation = $rid`.
* Consume (finalize) / raw deactivate:
  `DELETE FROM live_postings WHERE <ids> AND reservation = $rid` (or `IS NULL`);
  the posting stays in `postings` = Spent.
* `get_posting_states`: two statements (live table + `postings`) instead of
  three.

**Pros:**

* Good, because the live set is one table. The `UNION ALL` is gone, a reserve
  and a release are each one statement, and `get_posting_states` drops a
  statement.
* Good, because every guarantee of ADR-0006 holds. The
  `UPDATE ... WHERE reservation IS NULL` gives the same single-winner claim as
  the `DELETE` CAS did. The `reservation` column is still the durable,
  observable ownership that a recovery reads. The primitives still return the
  affected-row count that the saga reads.
* Good, because the value table `postings` stays append-only and INSERT-only.
  `live_postings` is still rebuildable in full, from `postings` plus the saga
  write-ahead records. So a corrupt hot table is a drop and a rebuild, and the
  disposability principle of ADR-0017 survives.

**Cons:**

* Bad, because the hot table now takes an `UPDATE`, which is the reservation
  flip. ADR-0017 had said that a hot table takes an `INSERT` and a `DELETE`
  alone, so a grant can withhold `UPDATE` everywhere. That no longer holds for
  `live_postings`. It still holds for the value tables.
* Bad, because the schema change goes one way only. Migration 008 merges the two
  tables and drops them.

#### Option 3: Keep the `UNION ALL` but hide it behind a view

A SQL `VIEW live_postings AS active UNION ALL reserved`.

**Pros:**

* Good, because a caller reads one name.

**Cons:**

* Bad, because it is the same `UNION ALL` at runtime. It saves nothing.

## Decision Outcome

Chosen option: **Option 2, one `live_postings` table with a nullable
`reservation`.** It removes the `UNION ALL`. It collapses a reserve and a
release to one statement each. Every correctness guarantee of ADR-0006 and
ADR-0016 survives.

There is one concession. The disposable hot table now takes an `UPDATE`, which
is the reservation flip. That `UPDATE` stays deliberately inside the rebuildable
hot table, and it never touches the append-only `postings` value table. So the
core driver of ADR-0017 is intact: no write path can corrupt or lose the source
of truth.

This supersedes the two-table hot-index *encoding* of ADR-0016 and ADR-0017.
Their principle stands, which is an append-only value table plus a disposable
hot index. Only the number of hot tables and the reserve verb change.

### Positive Consequences

* A live and spendable read is one index scan on `idx_live_owner`, with no
  `UNION ALL`.
* A reserve and a release are each one `UPDATE` statement. `get_posting_states`
  is two queries rather than three.
* `reservation IS NULL` against `= rid` still separates Active from Reserved. So
  the state is still derived, and a recovery still reads from the column that
  this saga reserved the posting.

### Negative Consequences

* The `live_postings` hot table takes an `UPDATE`. The grant that withholds
  `UPDATE` now covers the value tables alone and not the hot table.
* Migration 008 goes one way only, and it drops `active_postings` and
  `reserved_postings`.

## Links

* Supersedes the two-table hot-index encoding of
  [ADR-0016](0016-immutable-postings-index-tables.md) and
  [ADR-0017](0017-correctness-first-append-only-hot-indexes.md); their
  append-only-value / disposable-hot-index principle is unchanged.
* Preserves the reservation protocol of
  [ADR-0006](0006-reservation-protocol-posting-lifecycle.md) and the
  dumb-storage primitives of [ADR-0003](0003-dumb-storage-saga-recovery.md).
* Reflected in [storage-schema.md](../storage-schema.md).
