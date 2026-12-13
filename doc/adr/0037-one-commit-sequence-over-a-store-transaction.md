# One commit sequence over a store transaction

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-13
* Targeted modules: `kuatia-storage` (`tx`, `store`, `mem_store`),
  `kuatia-storage-sql` (`tx`, `commit`)
* Associated tickets/PRs: N/A

Number 0036 belongs to an unmerged branch, so this record takes the one after
it rather than reuse a number.

## Context and Problem Statement

[ADR-0023](0023-atomic-storage-commit.md) gave the store the atomic commit
boundary. `CommitStore::commit_envelope` takes a whole validated transfer, and
each backend applies it and enforces the stateful guards itself.

So each backend carried the whole commit policy: the idempotency read, the
freeze and close guard, the double-spend claim, the balance floor and ceiling,
the transfer record and the event, in that order. Two backends meant two copies.
`commit_transition` was a second pair of copies for the version chain.

The copies had already drifted. `InMemoryStore` derived the projected balance
**before** it applied the spends and the creates, from the surviving live rows
plus the created deltas. The SQL backend read it **after**, from a live set that
already held the result. Both answers were right. A guard written two times is a
guard that can disagree with itself, and nothing in the conformance suite would
have caught the day one of them did.

The cost also lands on anything new. A third backend has to reproduce the
sequence rather than implement a store, and a change to a guard has to be made
in every copy and kept identical by review.

## Decision Drivers

* A guard must have one definition. Two copies that agree today are a latent
  disagreement.
* The atomicity must not move. [ADR-0023](0023-atomic-storage-commit.md) is the
  reason there is no write-ahead record and no recovery.
* A guard must stay strict, which means it reads inside the transaction and not
  before it.
* A backend must stay able to apply a whole transfer its own way.
  [ADR-0023](0023-atomic-storage-commit.md) reserved exactly that route for a
  sharded store.
* `Ledger` holds `Arc<dyn Store>`, so nothing added here may break object
  safety.

## Considered Options

#### Option 1: Keep the duplication and test it harder

**Pros:**

* Good, because the conformance suite already drives both backends through one
  set of cases, so a divergence that changes an outcome is caught.

**Cons:**

* Bad, because the suite tests outcomes and not derivations. The two balance
  checks disagreed in how they computed the answer and agreed on the answer, so
  the suite stayed green.
* Bad, because the cost grows with every backend and every guard.

#### Option 2: Move the guards into the pure core

`kuatia-core` already holds `validate_and_plan`, which checks the same
invariants at snapshot time.

**Cons:**

* Bad, because the core is sans-IO by construction and a strict guard has to
  read inside the transaction. A guard that cannot read is the best-effort
  check that [ADR-0023](0023-atomic-storage-commit.md) replaced.

#### Option 3: A transaction handle, with the sequence written once over it

`CommitStore::begin` returns a `Box<dyn LedgerTx + '_>`. The backend answers
mechanical questions on it, and `apply_envelope` and `apply_transition` hold the
order. `commit_envelope` and `commit_transition` become provided methods over
those two.

**Pros:**

* Good, because a guard has one definition, and a backend cannot enforce a
  different one by accident.
* Good, because the atomicity stays where 0023 put it. The transaction is the
  store's, a commit is one `BEGIN..COMMIT`, and every guard still reads inside
  it.
* Good, because a provided method is overridable, so the sharded-backend route
  stays open.
* Good, because a new backend implements steps rather than policy.

**Cons:**

* Bad, because the trait surface grows from two methods to one plus a handful
  of steps, and each step needs a conformance test of its own.
* Bad, because a backend loses the chance to fuse a guard and its write into
  one statement, unless it overrides.
* Bad, because a store with no transaction of its own has to provide the
  rollback itself.

## Decision Outcome

Chosen option: **Option 3.**

`LedgerTx` is the transaction as the steps a commit needs: read a transfer
receipt, lock an account head, spend live postings, create postings, sum a live
balance, record a transfer, append an account version, append an event, commit.
Nothing on it decides anything.

`apply_envelope` and `apply_transition` in `kuatia_storage::tx` hold the order,
and that is the only copy. The caller commits the transaction when the sequence
applies and drops it otherwise, because a drop is a rollback.

### Where the sequence lives

In `kuatia-storage`, as a free function, and reached through a provided method
on `CommitStore`. Not in `kuatia-core`, which cannot read. Not in `kuatia`,
because then a `Store` implemented outside the workspace would have no sequence
at all and the conformance suite could not drive one.

### What a spend reports

`spend_live` returns a key and not a whole posting: the id, the owner and the
asset. The sequence needs the owner and the asset to know which balance moved,
and it never needs the value. A locking read also cannot join the asset
registry, because PostgreSQL refuses `FOR UPDATE` on the nullable side of an
outer join, and a `Posting` cannot be built without the asset definition.

The returned set is the single-winner claim. An id absent from it was already
spent or a concurrent commit took it, so the sequence compares the two sets
rather than trust a read taken before the delete.

### The balance is read after the writes

Both backends now report the balance the commit would leave behind, because the
sequence reads it after the spends and the creates are applied. That settles the
drift in favour of the SQL derivation, and it makes the read trivial: a sum over
the live rows, with no set of exclusions to carry.

A transaction therefore has to see its own uncommitted writes. That was true of
both backends already and was written down nowhere, so it is a conformance case
now.

### This is not a return to ADR-0003

[ADR-0003](0003-dumb-storage-saga-recovery.md) drove dumb primitives from a
saga because there was **no** shared transaction: it needed a write-ahead record
and `Ledger::recover()` to put a half-applied state back together. A handle is a
real transaction with real rollback. There is no write-ahead record, there is no
recovery, and a crash still leaves nothing half-applied.
[ADR-0023](0023-atomic-storage-commit.md) stands, refined: the store owns the
transaction, and the sequence over it is written once.

For the same reason this adds no posting state. "Reserve" is not a lifecycle
step here. The spend inside the transaction is the claim, it is invisible
outside, and a rollback undoes it, so
[ADR-0025](0025-one-live-set-no-reservations.md) holds: a posting is live or
spent with nothing between.

### Positive Consequences

* Each backend's `CommitStore` implementation is now the `begin` method alone.
  The policy that both carried is in one file.
* The two balance derivations became one.
* A third backend implements steps. It cannot enforce a different guard, and it
  cannot forget one.
* The provided methods are overridable, so a backend that can do better keeps
  the route ADR-0023 reserved.

### Negative Consequences

* `InMemoryStore` takes a write guard on the accounts where the commit used to
  take a read guard, because one handle serves both the commit and the
  transition. A concurrent account read now waits for an open transaction. It is
  the in-process backend, and the guard order is unchanged, so no deadlock
  follows.
* `InMemoryStore` has no rollback, so its handle logs what it touched and puts
  it back on drop. The log is proportional to the transaction and not to the
  ledger, and it is a second apply path to keep correct.
* A step is a round trip. The sequence takes one account lock per involved
  account, as the previous code did, so nothing regressed, but a set-oriented
  lock is now the obvious next cut and it was not made here.
* The SQL backend still writes one statement per created posting, per table. The
  step boundary makes a multi-row insert easy to add later and does not add it.
