# Conformance-tested storage with an in-memory reference

* Status: accepted (amended by ADR-0017)
* Authors: Cesar Rodas
* Date: 2026-06-29
* Targeted modules: `kuatia-storage` (`store_tests!`, `InMemoryStore`), `kuatia-storage-sql`
* Associated tickets/PRs: N/A

## Context and Problem Statement

`Store` is a trait with several sub-traits and more than one backend. There is
an in-memory store, and a SQL store over SQLite and PostgreSQL. Since the
dumb-storage saga recovery, the correctness of the saga depends on *identical*
behaviour from every backend. That goes down to the affected-row count that each
primitive returns.

So how do we guarantee that two independent `Store` implementations have exactly
the same observable semantics? And how do we keep them in step as the trait
changes?

## Decision Drivers

* **Semantic equivalence**: the in-memory store and the SQL store must return
  the same counts and the same state transitions. Otherwise the way the saga
  reads a count (the dumb-storage saga recovery) breaks on one backend.
* **One source of truth for behaviour**: the contract must be executable and not
  prose alone.
* **Cheap to extend**: a new backend, or a new sub-trait method, must make the
  obligations obvious.
* **Fast feedback**: a test must reach most of the semantics with no database.

## Considered Options

#### Option 1: Bespoke tests per backend

Each `Store` impl has its own hand-written test suite.

**Pros:**

* Good, because each suite can exploit backend specifics.

**Cons:**

* Bad, because the two suites drift. A behaviour that one backend tests can go
  untested on the other, and the two can then diverge.
* Bad, because there is no single definition of correct `Store` behaviour that
  anything can enforce.

#### Option 2: Trait documentation only (plus mocks)

State the semantics in doc comments, and let a caller mock the store.

**Pros:**

* Good, because it is low-effort up front.

**Cons:**

* Bad, because prose is not executable, so nothing stops a backend from a breach
  of it.
* Bad, because a mock encodes an *assumed* contract, and that assumption can
  itself be wrong.

#### Option 3: A shared conformance suite + an in-memory reference

A `store_tests!` macro generates one suite of `async` tests; every backend
(`InMemoryStore`, `SqlStore`) runs the same suite via its own factory.
`InMemoryStore` doubles as the **executable reference** for the intended
semantics. The convention is that every `Store` sub-trait method has a
conformance test, so new methods force new tests.

**Pros:**

* Good, because the suite holds both backends to one identical, executable
  contract. That contract covers the affected-row counts that the dumb-storage saga recovery depends
  on.
* Good, because `InMemoryStore` is a fast, dependency-free reference for the
  semantics and a ready test double for higher layers.
* Good, because a new backend is "run the macro with your factory," and a new
  sub-trait method is incomplete until its conformance test exists.

**Cons:**

* Bad, because the macro suite must stay backend-agnostic (no backend-specific
  assertions), so a few backend-specific behaviors still need separate tests.
* Bad, because someone must keep the in-memory reference an exact match for the
  SQL backend. It is a second implementation to keep honest, which is also the
  point of it.

## Decision Outcome

Chosen option: **Option 3, a shared `store_tests!` conformance suite with
`InMemoryStore` as the executable reference**. It is the only option that
*enforces* semantic equivalence across the backends. That became a hard
requirement once the saga began to read a count (the dumb-storage saga recovery).

It also gives a fast reference and test double, with no dependency. And it makes
the obligations explicit, both for a new backend and for a new method.

### Positive Consequences

* Both `InMemoryStore` and the SQL backend pass the same suite; a divergence in
  counts or transitions fails the build.
* New `Store` sub-trait methods come with conformance tests by convention.
* Higher layers (ledger, saga) test against the fast in-memory store.

### Negative Consequences

* The conformance suite must remain backend-neutral; genuinely backend-specific
  behavior needs its own tests.
* The in-memory reference is a second implementation that must track the SQL
  one.

## Links

* Underpins the dumb-storage saga recovery (equivalent count
  semantics across backends).
* Background: `crates/kuatia-storage/src/store_tests.rs` and the backend test
  harnesses.
