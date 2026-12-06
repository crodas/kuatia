# Dumb storage + durable saga recovery

* Status: superseded by ADR-0023
* Authors: Cesar Rodas
* Date: 2026-06-29
* Targeted modules: `kuatia-storage`, `kuatia-storage-sql`,
  `kuatia` (`ledger`, `saga`), `kuatia-core`
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0002 chose a saga commit pipeline. Its finalize step still sent everything
into one monolithic store transaction, `CommitStore::commit_transfer`. That one
database transaction held about eight responsibilities:

* The deactivate and the insert.
* The record, and the index on both sides.
* The CAS balance guards and the account-version guards.
* The reservation authorization.
* The event append.

Two problems came out of that.

First, the storage layer carried many domain assumptions. It read state,
enforced guards, and decided both the idempotency and the error semantics. That
cut against the goal of a simple record keeper.

Second, the crash recovery had a design, through `SagaStore` and the pause and
resume of `legend`, and nothing had wired it up. So that one transaction was the
*only* protection against a half-applied commit.

So what is the right division of responsibility between the store and the saga?
And how does a commit become crash-safe without that monolithic transaction?

## Decision Drivers

* **Simple storage**: the store must follow an instruction and report the
  result. It must make no domain decision. The correctness logic must live in
  one place that a test can reach.
* **Crash-safety with no global transaction**: recovery must converge from a
  crash at any point. It must never commit something that failed validation, and
  never consume a posting that it does not own.
* **No quiet divergence and no double-spend**: keep the unconditional
  double-spend guarantee that the reservation protocol gives.
* **A surface a test can reach**: one conformance test per primitive, and a
  recovery test that injects a crash. Both run over a small, well-defined
  surface.

## Considered Options

#### Option 1: Store is the atomic invariant boundary (`commit_transfer`)

Keep one store method. It applies the whole commit atomically and enforces every
guard inside one transaction.

**Pros:**

* Good, because atomicity and crash-safety are trivial on one database.
* Good, because every guard re-checks atomically with the write, and those are
  the floor, the version and the reservation.

**Cons:**

* Bad, because the store is no longer simple. It reads state, decides
  idempotency, enforces a domain guard, and chooses the error semantics.
* Bad, because it pins crash-safety to one transactional store. It composes with
  neither the multi-step ambition nor the multi-resource ambition of the saga
  (ADR-0002).
* Bad, because the commit and abort logic sits in two places, the saga and a
  large store method. Correctness is then hard to find and hard to test.

#### Option 2: Dumb storage + saga interpretation + durable recovery

A storage write method applies one update and returns the **number of affected
rows**, or an IO error. It never reads that count, never decides state, never
enforces idempotency and never compensates.

The saga reads the count. A full count means continue. A partial count is an
error, so it compensates. A zero count means it reads the state, and it
continues only when this same envelope or reservation already applied the
update. The saga then verifies every end state.

Crash-safety is a **write-ahead record with tracked phases**, which is
`PendingSaga {envelope, reservation, phase}`, plus an **idempotent
roll-forward** in `Ledger::recover()`.

**Pros:**

* Good, because the store is a thin record keeper with no domain logic. Every
  part of the commit's correctness lives in the saga, where a unit test reaches
  it.
* Good, because it composes with the saga model, and it needs no single
  transaction that covers everything.
* Good, because recovery is correct by construction. A `Reserving` saga runs
  again and **validates again**. A `Finalizing` saga already validated and owns
  its postings, so recovery rolls it forward through a path it verifies. Nothing
  commits until every consumed posting is confirmed `Inactive`.

**Cons:**

* Bad, because correctness now depends on the saga. The saga must implement the
  idempotency and the end-state check exactly, and the database gives no safety
  net.
* Bad, because two guards that re-checked atomically inside `commit_transfer`
  become **best-effort**, and those are the `CappedOverdraft` floor and the
  freeze and close checks. They validate again as the last step before the
  writes, and they are not strictly atomic with them.

## Decision Outcome

Chosen option: **Option 2, simple storage, where the saga reads the counts and a
durable recovery repairs a crash**. It is the only option that keeps the storage
layer simple and composable with the saga. It still gives crash-safety, and it
still gives unconditional double-spend safety.

In detail:

* **A storage primitive** returns `Result<u64, StoreError>`. Those primitives
  are `reserve_postings`, `release_postings`, `deactivate_postings`,
  `insert_postings`, `store_transfer(record, involved)`, and an idempotent
  `append_event`. This change removes the monolithic `commit_transfer`,
  `CommitStore` and `CommitRequest`, and the error variants that carried a write
  outcome.
* **The saga owns the commit**, in two steps, `reserve → finalize`. Validation
  runs inside finalize, as its last action before the write. That gives the
  narrowest window for the re-check of the floor and of the freeze and close
  guards. `finalize_envelope` verifies every end state. It creates nothing and
  stores nothing until **every** consumed posting is `Inactive`.
* **One commit path**: `commit(transfer)` resolves and then runs
  `commit_envelope`. `reverse()` runs the same path. There is no separate raw
  entry point and no separate atomic one.
* **A durable recovery**: the ledger writes a `PendingSaga` before any mutation,
  in the `Reserving` phase. It moves that record to `Finalizing` at the point of
  no return. `recover()` branches on the phase. The ledger deletes the record on
  a commit, or on a clean abort before finalize, and never otherwise. Recovery
  rolls forward and does not roll back, so no orphaned `PendingInactive` posting
  is left to reconcile.

The pause and resume of `legend` exist for an external wait, and not for a crash
checkpoint. So the durable recovery is this write-ahead layer around `legend`.
It does not serialize the execution that is in flight.

### Positive Consequences

* The storage surface is small and uniform, because it returns a count and never
  a verdict. One shared conformance suite covers it, and both the in-memory
  backend and the SQL backend pass that suite.
* Every part of the correctness of a commit, an abort and a recovery sits in the
  saga. Tests that inject a crash exercise it. They re-drive `Reserving`. They
  roll a partial finalize forward. They abort and release when an account is
  frozen. They refuse to double-spend a posting that something else took.
* Double-spend safety is unconditional, through the reservation protocol.

### Negative Consequences

* **The `CappedOverdraft` floor and the freeze and close guards are best-effort
  at their narrowest, and not strictly atomic.** Finalize validates again
  immediately before the writes, and on the recovery path too. That takes the
  window from the check to the write down to one step.

The check still does not fold into the write as a CAS, and nothing serializes
per account. So a concurrent commit inside that last gap can still breach a
floor. If anything ever needs a hard floor, a later record must add
serialization per `(account, asset)`, or a narrow CAS at commit time.
* The saga must keep its idempotency and verification invariants exact; the DB
  no longer provides a rollback safety net.

## Links

* Refines [ADR-0002](0002-saga-commit-pipeline.md) and supersedes its monolithic
  `commit_transfer` finalize.
* Builds on [ADR-0001](0001-modified-utxo-signed-postings.md).
* Background: [architecture.md](../architecture.md) (commit pipeline, recovery,
  the floor-under-concurrency section), [accounts.md](../accounts.md).
