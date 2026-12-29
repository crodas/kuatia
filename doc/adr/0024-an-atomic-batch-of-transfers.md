# An atomic batch of transfers, applied in order

> Revised by [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md). The overlay
> carries the consumed magnitude per side and no balance delta, because no bound
> reads a balance. Its spent map is hashed and the other two are ordered. The
> batch and its order still hold.

* Status: accepted (refined by ADR-0027, amended by ADR-0034)
* Authors: Cesar Rodas
* Date: 2026-12-13
* Targeted modules: `kuatia-core` (`batch`, `validate`), `kuatia-storage`
  (`tx::apply_batch`, `CommitStore`), `kuatia` (`Ledger::commit_all`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

A caller cannot fund an account and then spend from it as one atomic step.

One `Transfer` carries many movements, and the journaling model of
[journaling.md](../journaling.md) records that this is already a compound
journal entry. Its movements are simultaneous. `Ledger::resolve` reads its
selection candidates from the committed live set alone, so no movement spends
what another movement of the same transfer creates. An account that forbids
overdraft and holds nothing can pay nothing, whatever else the same entry
delivers to it.

That is the rule of the posting model: a consumed posting names a posting that
is already committed. The rule is worth keeping. A posting id carries the id of
the transfer that created it, and that id is the hash of the envelope. So a
transfer that consumed its own output would need its own id before it could
compute it.

`workflow::run_transfers` runs the legs in order. It gives compensation and not
atomicity. Each leg is its own transaction, a concurrent reader sees the state
between the legs, and the unwind is itself a commit that can fail. That last
case is why `LedgerError::CompensationFailed` exists, and such a failure leaves
the ledger part-applied.

A batch is also where the cost sits. One commit is one store transaction, so
SQLite pays one `fsync` per transfer and PostgreSQL pays one round trip per
transfer.

## Decision Drivers

* An account that forbids overdraft must be able to pass value through, in one
  atomic step, and keep its floor.
* The posting model must not change. A consumed posting names a committed
  posting.
* Each leg must keep its own content address, value date, book and reference,
  and must stay reversible on its own.
* A guard must stay strict. [ADR-0012](0012-atomic-storage-commit.md) says a
  stateful guard is re-checked inside the commit transaction.
* No stored bytes move, and `CANONICAL_VERSION` does not move.

## Considered Options

#### Option 1: Keep `workflow::run_transfers` and document it

**Pros:**

* Good, because nothing is added.

**Cons:**

* Bad, because it is compensation. A reversal is a commit and it can fail, and
  then the ledger holds half of the work.
* Bad, because every leg is a separate transaction. A concurrent reader sees an
  account funded and not yet spent, which is a state the caller never intended
  to publish.

#### Option 2: Let a movement consume what an earlier movement of the same transfer creates

A consumed entry names a position in `creates` rather than a `PostingId`, so the
content address closes. The posting is written into the immutable record and is
born spent, which keeps the gross flow.

**Pros:**

* Good, because the hop is then one journal entry and one id.
* Good, because the live set of the account in the middle does not grow.

**Cons:**

* Bad, because it changes what a transfer is. The movements of a transfer are a
  set today, and a position reference makes them a sequence. That collides with
  the net debit per `(account, asset)` that `draft_movements` already folds.
* Bad, because one entry still carries one value date, one book and one
  reference. A trade that settles at T+2 with a fee that books today is two
  value dates. A fee that reverses without the trade is two reversal units.
  So the hop would be expressible and the rest of the need would not.
* Bad, because it touches the preimage, the validation of a consumed posting,
  the reversal path and both stores. The surface is wide and the content address
  is in it.

#### Option 3: A batch of transfers, applied in order inside one transaction

`CommitStore::commit_batch` takes the requests and applies them in the order
given. `Ledger::commit_all` resolves and validates each transfer against the
state the transfers before it produce.

**Pros:**

* Good, because the posting model does not change. By the time request `k`
  runs, request `j < k` has written its rows, so the consumed posting names a
  committed row.
* Good, because each leg keeps its id, its value date, its book and its
  reference, and reverses on its own.
* Good, because the guards keep their shape. The delete of the consumed rows is
  still the single-winner claim, and the balance aggregate still reads the rows
  the earlier requests wrote.
* Good, because it is one transaction, which is the throughput lever as well.
* Good, because it is a third sequence over the `LedgerTx` of
  [ADR-0023](0023-one-commit-sequence-over-a-store-transaction.md), so
  `commit_batch` is provided and no backend writes batch code.

**Cons:**

* Bad, because resolve and validate run before the transaction, so they need an
  overlay of what the batch has planned. That is new state in the commit path.

## Decision Outcome

Chosen option: **Option 3.**

The movements of one transfer are simultaneous, and the transfers of a batch
are sequential. The batch adds order to the atomic unit, and order is what the
funding case needs.

### The overlay

`BatchOverlay` in `kuatia-core` holds what the batch already planned: the
consumed posting ids, the postings it created, and the net value change per
`(account, asset)`. `Ledger::commit_all` folds one plan in after each leg, and
the next leg reads three answers from it:

* the selection candidates, which are the stored live set less what the batch
  spent plus what the batch created;
* the posting behind a consumed id that the batch itself created, which the
  loader cannot fetch because nothing is in the store yet;
* the balance to check a floor or a ceiling against, which is the stored balance
  plus the batch delta.

`validate_and_plan` does not change. `PlanInput` already takes the consumed
postings and the balances from its caller, and `resolve_envelope` already takes
its candidate set as an argument. The overlay belongs in the caller, and the
pure core keeps its shape.

The maps of the overlay are ordered and not hashed. Candidate order decides
which postings a selection consumes, and that decides the content address. So a
hashed iteration would make a transfer id depend on the memory layout.

### The semantics are sequential and the effect is atomic

Envelope `k` validates against the state that envelopes `0` to `k-1` produce,
which is how a caller reads a list. The batch is not netted and the net is not
committed. A `TransferRecord` stores the `Envelope` and not the movements, so
the postings are the only record of what moved. A net would erase the gross flow
through every account in the middle. A net would also pass a floor breach
in the middle of the batch, and each leg is its own journal entry.

For the same reason the balance guard stays per request inside the transaction.
One pass at the end of the batch would be cheaper and would pass that breach.

### The lock order

The SQL backend takes `FOR UPDATE` on the account-head rows before it writes any
live-posting row. A batch takes that lock for the union of the involved
accounts of every request, sorted by `(id, sub)`, once and before any write.
Without one order that every batch agrees on, two batches that share an account
deadlock. `InMemoryStore` takes its write guards for the length of the
transaction, in the order it already fixes, so the batch is atomic there for
free.

### Idempotency

A batch carries no id of its own, and each transfer keeps its content address,
so a replay is decided per request. Every request already committed returns the
stored receipts and applies nothing, which is the retry after a lost response.
No request already committed applies the batch. Some but not all is refused as
`BatchOutcome::PartialReplay`, because an atomic batch cannot reach that state
itself. One of those transfers was committed on its own, and a guess about which
state the caller wanted is worse than a refusal.

`Ledger::commit_all` takes intents, and resolution reads the live set. So a
second call with the same intents resolves against the state the first call
produced. A single `Ledger::commit` has that property already, and this adds no
new rule.

### What a compound entry is not

A compound entry is not a batch, and the reverse holds too. One entry is right
whenever no account must pay an asset it does not already hold. A currency
exchange between two parties never fails that test, fees included. Each side
pays in the currency it holds, and receives the other one. The batch exists
for the shape that does fail it, and for the leg that needs a record of its own.

`workflow::run_transfers` stays, and its old justification was wrong. The
roadmap kept it for the case where each transfer must stay separately
reversible, and a transfer in a batch is separately reversible. Two cases are
left to it. One is a leg count above `MAX_BATCH_TRANSFERS`. The other is a
caller that wants the progress of the earlier legs to survive a later failure.

### Positive Consequences

* An account that forbids overdraft passes value through in one atomic step and
  keeps its floor.
* A multi-leg settlement costs one store transaction rather than one per leg.
* `LedgerError::CompensationFailed` stops being reachable for any caller that
  moves to `commit_all`, so the part-applied state goes with it.
* An envelope with more created postings than a `u16` index can name is refused
  now. A posting id carries that index, so a larger envelope minted colliding
  ids and overwrote its own postings without a word. A batch multiplies the
  created postings per transaction, which made the unchecked cast worth closing
  here.

### Negative Consequences

* The commit path holds state between the legs of a batch. The overlay is pure
  and testable, and it is still state where there was none.
* A batch holds the account-head locks of every request in it for the length of
  one transaction. `MAX_BATCH_TRANSFERS` bounds how long a concurrent writer
  waits behind it, and the bound is a constant rather than a measurement.
* The event log of `InMemoryStore` scans itself for a dedup key on every append,
  so a long batch costs one scan per request there. The SQL backends use a
  unique index and do not.
