# Fault injection, with the audit walk as the oracle

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-17
* Targeted modules: `kuatia` (`tests/simulation.rs`, `ledger::verify`),
  `kuatia-core` (`tests/properties.rs`), `kuatia-money`
  (`tests/properties.rs`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

[ADR-0015](0015-atomic-storage-commit.md) claims that a commit is
all-or-nothing, so a crash leaves no half-applied state and the library needs no
write-ahead log, no `PendingSaga` and no `Ledger::recover()`. That claim removed
a whole subsystem, and no test asserted it.

[ADR-0038](0038-the-audit-walk.md) then built `Ledger::verify`, which states
what a clean store looks like. So the oracle a fault injection needs exists
already, and what was missing is the thing that drives the store toward a dirty
one.

The same gap runs through the pure core. `posting_resolution.rs` flags its own
branches as the ones most worth a property test, and every test of them is a
hand-written example. The storage codec is worse: ADR-0016 lets the database
order and compare an amount column directly, which rests on the byte order of
the encoding matching the numeric order of the value. One inversion would
corrupt `MIN`, `MAX` and every range predicate, and it would report no error.

## Decision Drivers

* The simulation must assert an invariant that already exists. A test that
  invents its own notion of clean proves only that two pieces of test code
  agree.
* It must be deterministic. A failure has to reproduce from what the report
  says, with no seed to carry around.
* It must not become a subsystem. The store contract is eight small traits and
  the core is pure, so a fault injection is a test fixture.
* The oracle has to be able to fail. A walk that reports clean whatever happens
  would make the whole sweep vacuous.

## Considered Options

#### Option 1: Assert the invariants by hand after each injected fault

**Pros:**

* Good, because the assertion names the exact state it expects.

**Cons:**

* Bad, because it is a second definition of a clean store, written beside the
  first one. The two drift, and the test passes while the walk is wrong.

#### Option 2: A simulation crate, in the shape of TigerBeetle's VOPR

**Pros:**

* Good, because it could drive concurrency and time as well as faults.

**Cons:**

* Bad, because a crate needs a release, a version and a public surface, and
  this needs none of those.
* Bad, because the cost is front-loaded. A wrapper over the existing store
  finds the first class of fault for a fraction of the work.

#### Option 3: A store wrapper that fails the nth transaction step, with
`verify()` as the assertion

**Pros:**

* Good, because the invariant is the library's own and not the test's.
* Good, because the step number is the whole reproduction. There is no seed and
  nothing to re-run.
* Good, because it needs no change to the store contract: `begin` is the one
  method a backend writes (ADR-0028), so one override reaches every step.

**Cons:**

* Bad, because it covers a fault inside one transaction and not a fault between
  two. A process that dies between a commit and the read that follows it is out
  of scope.
* Bad, because the step count is a property of the commit sequence, so a new
  step in that sequence silently widens what the sweep covers. The test
  measures the count rather than naming it, which keeps the coverage honest and
  not the intent.

## Decision Outcome

Chosen option: Option 3, plus property tests in the two crates that are pure.

`crates/kuatia/tests/simulation.rs` holds a `FaultyStore` that delegates every
method of the eight sub-traits to `InMemoryStore` and overrides `begin`. The
transaction it hands back counts its steps against a shared countdown and
returns a `StoreError` at the chosen one. The commit path then abandons the
transaction, `MemTx` rolls back on drop, and the test asserts
`report.is_clean()` and that no value moved.

The sweep covers every step of one commit, and three points inside a batch. A
fourth test spends a live posting outside any commit, so the oracle is shown to
fail on a store that is dirty.

The property tests sit in `kuatia-core` and `kuatia-money`, because both are
pure. They cover the greedy selection, the agreement between resolve and
validate, the content address, the storage codec, the checked arithmetic and the
decimal round trip.

### What the sweep found

The oracle test failed on its first run, and the walk was what was wrong.

`Ledger::verify` checked the live index in one direction only. Every live row
had to be a real posting that nothing consumed, and nothing checked the
converse: that a posting a transfer created is still live unless a transfer
consumed it. So a row deleted from the live index out of band was invisible,
which is value leaving the ledger with no entry to account for it. That is the
exact shape a half-applied transaction would leave, so the one fault class the
walk existed to catch was the one it missed.

The fix costs no new store read. A created posting's id is the transfer plus its
position in the envelope, so the walk derives the whole created set from the
transfer log it already pages. `Finding::MissingLivePosting` names the posting
and the transfer that created it.

### Positive Consequences

* The claim of ADR-0015 is asserted and no longer only argued.
* The audit walk checks the live index in both directions, so it now catches
  value that left with no entry.
* A regression in the commit sequence shows up as a dirty store at a named step.

### Negative Consequences

* `Finding` gained a variant. It is `#[non_exhaustive]`, so a caller that reads
  findings needs no change (ADR-0036).
* The `FaultyStore` repeats every method of the eight sub-traits as a
  delegation. A change to the `Store` trait changes it too, which is the price
  of a wrapper with no blanket delegation in the language.
* The sweep covers a fault inside one transaction alone. A fault between two
  commits is not simulated, and no record claims anything about it.

## Links

* Asserts [ADR-0015](0015-atomic-storage-commit.md) and
  [ADR-0016](0016-native-money-columns.md)
* Extends [ADR-0038](0038-the-audit-walk.md)
