# Reversal via compensating transfers, not deletion

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-06-29
* Targeted modules: `kuatia` (`ledger::reverse`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

Something must sometimes undo a committed transfer. A mistaken payment is one
case, and a saga that compensates for a later failure is another.

The whole value of the ledger is that a replay of an append-only log audits it
(ADR-0001). So how do we undo a transfer and keep that property?

## Decision Drivers

* **Audit integrity**: nothing must ever rewrite the history. "What happened"
  covers the mistake and its correction.
* **Consistency with the model**: an undo must use the same machinery as a
  normal commit, and not a special back door.
* **Idempotency**: two undos must not undo twice, and a compensation that
  something retries is one such case.
* **Composability**: saga compensation needs a reliable, reusable undo.

## Considered Options

#### Option 1: Delete or mutate the original postings/record

Remove the created postings physically, and restore the consumed ones. Or edit
the transfer record to undo it.

**Pros:**

* Good, because the state after the undo is clean, as if the transfer never
  happened.

**Cons:**

* Bad, because it destroys the history. A replay can no longer reconstruct the
  ledger, which defeats ADR-0001.
* Bad, because it is a privileged mutation path outside the normal commit model.
  It carries its own concurrency hazard and its own crash hazard.

#### Option 2: A `void`/`reversed` flag on the transfer

Mark the original as voided rather than a delete of it.

**Pros:**

* Good, because the original row is preserved.

**Cons:**

* Bad, because a balance then depends on how something reads a flag, and not on
  a sum of postings alone. The projection is no longer the sum of the `Active`
  postings.
* Bad, because it adds mutable state to a record that is otherwise append-only.
  It also adds a second code path, to answer whether a transfer is in effect.

#### Option 3: A compensating transfer (an inverse envelope)

`reverse(id)` loads the original transfer and builds an inverse envelope. That
envelope consumes the postings the original created. It recreates the postings
the original consumed, as new postings. It then commits through the normal
`commit_envelope` path.

Nothing is deleted and nothing is mutated. The reversal is itself a
content-addressed transfer.

**Pros:**

* Good, because the history survives in full. Both the original and its reversal
  appear in the log, and a balance stays the sum of the `Active` postings.
* Good, because it reuses the exact commit path, which is
  `reserve → validate → finalize` with its recovery and its idempotency. It
  needs no special undo machinery.
* Good, because it is idempotent. The reversal envelope is deterministic and
  content-addressed, so a second commit of it returns the same receipt.
* Good, because it gives saga compensation one reliable primitive.

**Cons:**

* Bad, because the state after the undo is not as if the transfer never
  happened. There are two transfers now, which is the intent, and a reader who
  does not expect that finds it noisy.
* Bad, because a reversal is a real commit, so the same validation applies to
  it. It cannot reverse a posting that a later transfer already consumed, and
  the ledger reports that as a normal failure.

## Decision Outcome

Chosen option: **Option 3, a reversal as a compensating transfer**. It is the
only option that keeps the append-only audit log that a replay can read
(ADR-0001). It reuses the normal commit and recovery path, which is already
hardened. The content address makes it idempotent.

### Positive Consequences

* `reverse()` is a thin wrapper over `commit_envelope`. The compensation in a
  saga finalize uses it to undo a committed step.
* The audit trail shows the original and the correction. A balance stays a pure
  projection over the `Active` postings.

### Negative Consequences

* An undo is visible as a second transfer, by design, and not as an erasure.
* Normal validation applies to a reversal, and so does normal availability. It
  can legitimately fail when the world moved on, and that surfaces as an
  ordinary error.

## Links

* Keeps the audit model of [ADR-0001](0001-modified-utxo-signed-postings.md).
  Reuses [ADR-0002](0002-saga-commit-pipeline.md) and
  [ADR-0003](0003-dumb-storage-saga-recovery.md).
* Background: [transfers.md](../transfers.md), under "Reversal".
