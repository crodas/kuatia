# A settlement of an inflight is one transaction

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-17
* Targeted modules: `kuatia` (`inflight`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

The settlement half of the two-phase flow was not atomic, and its own
documentation said so:

> Movements settle in order, each in its own commit, so the batch is not
> atomic. A movement that fails leaves the confirmations before it applied.

`confirm`, `confirm_all` and `void` each looped over their legs and called
`commit` once per leg. A failure on leg `k` left legs `0` to `k-1` applied, with
no record that the caller asked for more and no verb to undo them. A caller that
confirms a trade of four legs and gets a failure on the last one holds a ledger
state that no intent produced.

[ADR-0008](0008-inflight-holds-via-holding-accounts.md) built the flow out of
ordinary commits on purpose, and that is still the right shape. What was missing
is the verb that applies several ordinary commits as one unit.
[ADR-0024](0024-an-atomic-batch-of-transfers.md) shipped it as `commit_all` in
the previous cycle, and the inflight flow was not moved onto it.

## Decision Drivers

* A two-phase flow exists to make a settlement certain. A settlement that can
  half apply defeats the reason a caller reached for it.
* The fix must not add a new state. The hold accounts and the metadata leg table
  already hold everything the flow needs.
* An over-confirmation must be refused before the commit and not only by the
  overdraft guard, because the guard reports the position in a batch and the
  pre-check reports the amount.
* The three settlement verbs must behave alike. A caller must not have to know
  which one is atomic.

## Considered Options

#### Option 1: Keep the per-leg commit and document it

**Pros:**

* Good, because no leg count bounds a settlement.
* Good, because the error a caller sees names the leg directly, and not a
  position inside a batch.

**Cons:**

* Bad, because the caller owns a compensation it has no verb for. `reverse`
  undoes one transfer, and the caller must track which legs applied.
* Bad, because a hold that is partly drained reads as `PartiallyConfirmed`,
  which is a state the caller never asked for and cannot tell from a deliberate
  partial confirmation.

#### Option 2: Run the legs through `workflow::run_transfers`

**Pros:**

* Good, because a failure unwinds the earlier legs through `reverse`.

**Cons:**

* Bad, because the unwind is itself a set of commits that can fail, so the
  guarantee is best effort.
* Bad, because the reversal entries are permanent. A settlement that never
  happened would leave two entries per leg in the history of the account.

#### Option 3: Build one transfer per leg and pass the set to `commit_all`

**Pros:**

* Good, because the store applies the whole set in one transaction. A refusal on
  any leg applies none of them, and no unwind exists to fail.
* Good, because each leg keeps its own content address, its own metadata and its
  own reversibility. The record of a settled leg does not change.
* Good, because `commit_all` resolves leg `k` against the state legs `0` to
  `k-1` produce. Two legs that draw the same hold therefore resolve correctly,
  which the per-leg loop also did and only by accident of the commit order.

**Cons:**

* Bad, because `MAX_BATCH_TRANSFERS` bounds the leg count of one settlement at
  128. A settlement of more legs is refused where it used to apply one at a
  time.

## Decision Outcome

Chosen option: Option 3. The three verbs build a `Settlement` per leg, and one
private `settle_all` turns the set into transfers and calls `commit_all`.

The cap is the cost and it is accepted. A settlement of more than 128 legs is
refused with `LedgerError::BatchTooLarge`, and the caller splits it. The
alternative is a settlement that can half apply, which is the failure this
record exists to remove.

`confirm` also gained a cumulative pre-check. It reads the balance of a hold
once per movement and compares the running claim on that hold against it, rather
than each movement against the same figure. Two movements that drew the same
hold could both pass the old check, and only the overdraft guard inside the
commit stopped the pair. That guard still stops it, and it now reports a
position in a batch where the pre-check reports the amount that is short.

### Positive Consequences

* A failure in a settlement leaves the ledger as it was before the call.
* `InflightState::PartiallyConfirmed` now means a partial confirmation the
  caller asked for, and never the residue of a failure.
* The three settlement verbs give the same guarantee.

### Negative Consequences

* A settlement of more than 128 legs needs more than one call, and the caller
  owns the split. Such a split is not atomic across its parts.
* A refusal inside the transaction arrives as `LedgerError::BatchRejected`,
  which names the position of the leg and carries the error it would have
  produced alone. A caller that matched the inner error directly reads one level
  deeper now.

## Links

* Refines [ADR-0008](0008-inflight-holds-via-holding-accounts.md)
* Uses [ADR-0024](0024-an-atomic-batch-of-transfers.md)
