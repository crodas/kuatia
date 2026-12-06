# Correctness-first storage: append-only value tables, disposable hot indexes

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-07-11
* Targeted modules: `kuatia-storage`, `kuatia-storage-sql`, and the storage
  schema (postings, accounts, and their hot tables)
* Associated tickets/PRs: N/A

## Context and Problem Statement

The correctness of the ledger rests on one rule: the ledger must never lose or
corrupt value and audit data. Earlier decisions built the storage piece by
piece. ADR-0001 made value immutable signed postings. ADR-0006 added the
reservation lifecycle. ADR-0016 took the lifecycle state of a posting out of a
mutable column and put it in separate tables. Accounts took the same append-only
shape, and the separate tables later gained full row copies for direct reads.

This record states the principle that those changes came to. The *why* is then
explicit, and not implied across three records. The question is this: what shape
must the schema have? The correctness of the ledger must not depend on the trust
that every write path touches mutable state correctly.

## Decision Drivers

* **Correctness (primary).** A bug or a mistaken write must not corrupt or lose
  the source of truth. A mistake in a fast-access structure must be recoverable,
  and not a data-loss event.
* **Least privilege / defense in depth.** The database itself must be able to
  reject the dangerous operations, and not the application alone. This is
  possible only if the write patterns map to a small, grantable set of
  operations.
* **Read performance.** The common "what is spendable / what is the current
  account" reads must hit a small, dedicated structure, and must not scan
  history.

## Considered Options

#### Option 1: Mutable-in-place columns

Keep one table per entity and mutate a `status` / current-version column in
place with `UPDATE`.

**Pros:**

* Good, because state is co-located with the row (one table, no duplication).

**Cons:**

* Bad, because the value and audit data lives in a table that is updated in
  place. So a bug or a compromised credential can silently rewrite or lose
  history. Correctness depends entirely on the correctness of every write path.
* Bad, because the commit role must hold `UPDATE` on the table that carries the
  value. No one can then withhold that grant as a safety net.

#### Option 2: One table plus a partial index on the mutable column

Keep the single mutable table but add a partial index over the "live" rows.

**Pros:**

* Good, because hot reads can use the partial index.

**Cons:**

* Bad, because the table is still mutated in place, with the same correctness
  and privilege problems as Option 1. The hot and cold rows still share one
  mutable table that grows forever.

#### Option 3: Append-only value tables plus disposable hot indexes

Split every entity into two kinds of table:

* An **append-only value / audit table** that is only ever inserted into and
  never updated or deleted. This is the immutable source of truth: `postings`
  (every posting ever created), `accounts` (every account version).
* Zero or more **disposable hot tables** that index the current / live subset
  for fast access. `INSERT` and `DELETE` alone maintain them, never `UPDATE`,
  and the value tables rebuild them in full. They are `active_postings` and
  `reserved_postings` (the spendable / in-flight set), and `account_head` (the
  current version of each account).

Derived state (the lifecycle of a posting, the current version of an account) is
read from hot-table membership, and not from a mutable column. The hot tables
carry full row copies of the live set. So a read hits them directly and joins
nothing back to the value tables.

**Pros:**

* Good, because the source of truth is append-only, so no write path can corrupt
  or lose it. Correctness no longer depends on the trust that an update is
  right.
* Good, because a bug in a disposable hot table is recoverable. The value tables
  derive the hot tables, so a caller can drop a hot table and rebuild it.
* Good, because the whole write path reduces to `INSERT` and `DELETE`, and the
  database enforces that with grants. The ledger role gets `INSERT` on the value
  tables, `INSERT` + `DELETE` on the hot tables, and `UPDATE` on nothing. The
  margin for error is enforced below the application.
* Good, because the hot tables are small and directly readable, so the common
  reads are fast.

**Cons:**

* Bad, because live rows are duplicated between a value table and its hot table.
* Bad, because the write primitives must keep the hot tables consistent with the
  value tables (reserve/release/consume move rows between hot tables).
* Bad, because per-row state is a membership probe across tables rather than a
  single column read.

## Decision Outcome

Chosen option: **Option 3, append-only value tables plus disposable hot
indexes.** Correctness decides it. An append-only source of truth means that no
write can corrupt or lose it. All mutation stays in `INSERT` and `DELETE`, so
the database enforces that guarantee through grants and trusts the application
with nothing. The performance and least-privilege benefits follow from the same
shape.

The rule from here on: value and audit data lives only in append-only tables.
Anything mutable is a disposable hot table that indexes the current or live
subset. `INSERT` and `DELETE` alone maintain it, and the value tables rebuild
it.

### Positive Consequences

* The source of truth (`postings`, `accounts`) is append-only and tamper-evident
  by construction.
* The write path is grantable as `INSERT` + `DELETE` with no `UPDATE` anywhere,
  so the database rejects the dangerous operation independently of the code.
* Hot tables are disposable and rebuildable, so a defect there is recoverable
  rather than a loss of truth.
* Hot reads hit small, dedicated, directly-readable tables.

### Negative Consequences

* Live rows are stored twice (value table + hot table).
* The move primitives (reserve/release/consume) own the consistency of the hot
  tables against the value tables.
* A read of the state of one entity is a membership probe, and not one column.

## Links

* Generalizes and refines [ADR-0016](0016-immutable-postings-index-tables.md),
  and supersedes its "id-only" hot-table detail. The hot tables now carry full
  row copies, so a read does not merge back to the value table.
* Builds on [ADR-0001](0001-modified-utxo-signed-postings.md) (value as
  immutable signed postings) and
  [ADR-0006](0006-reservation-protocol-posting-lifecycle.md) (the reservation
  lifecycle the hot tables encode).
* Covers `account_head` (the current-version hot table for accounts) and the
  set-based reserve/release/consume primitives that move rows between hot
  tables.
