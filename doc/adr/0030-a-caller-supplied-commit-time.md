# A caller-supplied commit time, for an import

* Status: accepted (amended by ADR-0036)
* Authors: Cesar Rodas
* Date: 2026-12-16
* Targeted modules: `kuatia-types` (`transfer`), `kuatia` (`ledger::commit`,
  `ledger::balance`, `error`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

Nobody can move a live ledger into this library with its real history.

`created_at` comes from `now_millis()` inside the commit path, so every
imported entry is stamped with the instant of the import. `balance_as_of` over
such rows answers for the import date, and the whole point of an as-of read is
lost for the part of the history that matters most. An operator evaluating the
library has to choose between keeping their history and using the library.

[ADR-0016](0016-value-date-separate-from-commit-time.md) considered this exact
feature and rejected it. It is quoted here in full, because this record reverses
that part of it:

> The obvious shape is unsafe here, and that shape is a `created_at` that the
> caller sets. `created_at` is the clock that the balance cache folds its tail
> against. `balance` reads the closest cache point, then adds every transfer
> that committed after that point's watermark.
>
> A backdated `created_at` would place a transfer behind a watermark that
> exists. The cached `balance` would then leave that transfer out without a
> word, and `balance_exact` would include it. That breaks the invariant which
> the projection suite exists to assert.

That reasoning is correct and it is not answered by wishing. It is answered by
making the case impossible rather than tolerable.

## Decision Drivers

* The failure ADR-0016 names must become unreachable, and not merely
  documented.
* An imported entry must keep the `TransferId` it had. A backfill that
  renumbers the history is not a backfill.
* `CANONICAL_VERSION` must not move. ADR-0016 already paid that cost once, for
  the value date.
* A native commit must pay nothing. The common path is a commit with no
  supplied time.
* The value date must stay what it is. These are two different facts and one
  must not absorb the other.

## Considered Options

#### Option 1: Keep the rejection

**Pros:**

* Good, because the record stands and the cache is safe by construction.

**Cons:**

* Bad, because it leaves the largest adoption block in place for a hazard that
  a guard can remove. The rejection was about a consequence, not a principle.

#### Option 2: Let the caller set any instant, and document the hazard

**Pros:**

* Good, because the code is three lines.

**Cons:**

* Bad, because it moves a correctness rule into an operator instruction. The
  two balance reads then disagree on a real deployment, silently, and the
  projection suite is the only thing that would have caught it.

#### Option 3: Let the caller set an instant, and refuse one that lands behind a cache point

**Pros:**

* Good, because it answers ADR-0016 at the exact point of its objection. A row
  can no longer sit behind a watermark, so the two reads cannot diverge.
* Good, because a native commit reads nothing extra. The guard runs only when
  an instant is supplied.
* Good, because the instant is not in the content address, so an imported
  entry keeps its id.

**Cons:**

* Bad, because an import must now run before the reads that build cache points,
  or into a fresh ledger. An import into a long-running ledger is refused
  rather than reordered.
* Bad, because the column now means "the instant the entry was committed to the
  ledger that is the source of truth for it", and a reader of the column alone
  cannot tell an imported row from a native one.

## Decision Outcome

Chosen option: "Option 3".

`Transfer` carries `created_at: Option<i64>`, set through
`TransferBuilder::created_at`. `None` takes the clock, which is every native
commit.

**The guard.** When an instant is supplied, the ledger reads the newest cache
point of every `(account, asset)` the commit touches and refuses an instant at
or below its watermark, as
`LedgerError::CommitTimeBehindWatermark { account, asset, supplied, watermark }`.
Both sides count: a consumed posting moves the balance of its owner as surely
as a created one. The store has no clock and
`get_closest_balance_projections` answers at or before what it is given, so
`i64::MAX` asks for the newest point. That idiom existed only in tests before
this change.

**The hash does not move.** The instant rides on `TransferRecord`, which the
content address does not cover, and it reaches the commit path as a parameter
of a private `commit_envelope_at` rather than as a field of `Envelope`. So
`CANONICAL_VERSION` holds at 6, the golden vector does not move, and an entry
imported with its original movements, reference and value date keeps the
`TransferId` it had. A test asserts that against a second ledger.

**This is not the value date.** `value_date` is the business day an entry takes
effect, it is inside the content address, and it bounds no read of the cache.
`created_at` is the instant the entry was committed, it is outside the content
address, and every balance read is ordered by it. ADR-0016 built that seam and
this record does not touch it.

**What the guard does not cover.** `LedgerEvent.seq` is monotonic by
assignment, so an imported transfer appears at the end of the event stream
whatever its `created_at`. A projection reading `get_events_since` sees
imported history as new. That is inherent to a derived stream
([ADR-0005](0005-event-stream-vs-transfer-log.md)) and no guard here can change
it. An import into a deployment with live subscribers must account for it.

### Positive Consequences

* An existing ledger can be imported with its real commit times, and
  `balance_as_of` answers for the real dates.
* The projection suite gains a deterministic clock. It slept three
  milliseconds between batches because two commits inside one millisecond
  share a stamp, and a supplied instant removes that need.

### Negative Consequences

* An import into a ledger that has already served balance reads is refused per
  account, and the operator must import before those reads or into a fresh
  store. The failure is loud, which is the trade this record makes.
* A reader of `created_at` cannot tell an imported row from a native one. The
  alternative was a marker inside the content address, which would have changed
  every imported id and defeated the purpose.

## Links

* Amends [ADR-0016](0016-value-date-separate-from-commit-time.md), which
  rejected this feature. The value-date decision of that record stands
  unchanged.
* Constrained by [ADR-0011](0011-cached-balance-projection.md), which owns the
  watermark this guard reads.
* The event-stream gap belongs to
  [ADR-0005](0005-event-stream-vs-transfer-log.md).
