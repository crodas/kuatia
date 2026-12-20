# A report of independent commits

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-16
* Targeted modules: `kuatia` (`Ledger::commit_each`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

A caller with many unrelated transfers has no verb that reports each one.

`Ledger::commit_all` applies a batch as one atomic unit
([ADR-0024](0024-an-atomic-batch-of-transfers.md)). One refusal discards every
transfer, the ones before it included. That is correct for legs of one
accounting event, and wrong for a hundred payments that share nothing: a single
account with no funds costs the other ninety-nine.

`workflow::run_transfers` is worse for this shape. It reverses every success in
last-in-first-out order and returns the first error, so the caller learns which
transfer failed and keeps none of the work.

So a caller who wants the good transfers applied writes the loop, and then
carries the error type of each iteration. The loop is three lines and the verb
is discoverable, which is the whole argument.

## Decision Drivers

* A refusal must cost one transfer and not the batch.
* The caller must learn which transfer failed, and why, without a second read.
* No new commit sequence. A transfer must reach the store the one way it
  already does.
* `commit_all` must not change. Atomicity is what a caller asks it for.
* No stored bytes move, and `CANONICAL_VERSION` does not move.

## Considered Options

#### Option 1: Document the loop and add nothing

**Pros:**

* Good, because the loop over `commit` already works and is three lines.

**Cons:**

* Bad, because the shape is common and nothing names it. A reader who finds
  `commit_all` and `run_transfers` reasonably concludes that the library has an
  opinion against independent commits, and it does not.
* Bad, because the obvious loop reaches for `?` and then silently becomes
  fail-fast, which is the behaviour the caller did not want.

#### Option 2: Give `commit_all` a partial mode

A flag or a second entry point that keeps the successes.

**Pros:**

* Good, because one verb covers both shapes.

**Cons:**

* Bad, because the two differ in the guarantee and not in a setting. An atomic
  batch holds every account-head lock for one transaction and resolves each
  transfer against an overlay. An independent run holds one lock at a time and
  resolves against the store. A flag over that pair hides which guarantee is in
  force.
* Bad, because the return type would have to serve both, so the atomic caller
  pays for a per-transfer error it can never see.

#### Option 3: A separate verb that reports each outcome

`commit_each(&[Transfer]) -> Vec<Result<Receipt, LedgerError>>`, a loop over
the existing `commit`.

**Pros:**

* Good, because each guarantee keeps its own verb and its own return type.
* Good, because it adds no commit sequence. `commit` already resolves,
  validates and calls `commit_envelope`, and the store re-checks every guard
  inside that transaction.
* Good, because idempotency needs no new concept. Each commit is content
  addressed, so a replayed transfer comes back as its stored receipt.

**Cons:**

* Bad, because the library now has three multi-transfer verbs, and a reader
  must pick between them.
* Bad, because a caller that wanted atomicity and reached for this one gets
  partial application with no error to warn it.

## Decision Outcome

Chosen option: "Option 3", because the guarantee is what differs and a
guarantee belongs in a signature rather than an argument. The verb is a loop
over `commit`, so it inherits every guard and adds no path to audit.

The return is `Vec<Result<Receipt, LedgerError>>` with **no outer `Result`**.
No failure of this verb is global. A store that stops answering reports itself
on every entry, and an empty slice commits nothing, which is an outcome and not
a fault. `commit_all` returns `EmptyBatch` for an empty slice because an atomic
unit of no transfers names no state, and that reasoning does not carry here.
A caller who wants the first error writes
`.into_iter().collect::<Result<Vec<_>, _>>()`.

No cap applies. `MAX_BATCH_TRANSFERS` bounds how long one transaction holds the
account-head locks of every request, and this verb holds one transaction at a
time.

`BatchOverlay` is not used. A batch needs it because resolution runs before the
transaction, so transfer `k` must be shown what transfers `0` to `k-1` plan.
Here each transfer is committed before the next one resolves, so the store is
the overlay. A transfer can therefore still spend what an earlier one
delivered, for a different reason than in a batch.

### Positive Consequences

* The three shapes now each have a verb. One transfer is one event with
  simultaneous legs, `commit_all` is one event with ordered legs, and
  `commit_each` is many events that share nothing.
* `BatchPartialReplay` and `ConsumedPostingMissing` cannot arise here. No
  transfer shares a transaction with another, so a replay is a receipt.

### Negative Consequences

* Partial application is now reachable through a verb that does not say so in
  its name. A caller that confuses it with `commit_all` gets some of its work
  applied and no error.
* A long slice is a long sequence of transactions. SQLite pays one `fsync` per
  transfer, which `commit_all` exists partly to avoid.

## Links

* Refines [ADR-0024](0024-an-atomic-batch-of-transfers.md), which owns the
  atomic batch this verb is the counterpart to.
* Builds on [ADR-0012](0012-atomic-storage-commit.md), which makes one commit
  one store transaction.
* Builds on [ADR-0023](0023-one-commit-sequence-over-a-store-transaction.md),
  which keeps the envelope sequence in one place.
