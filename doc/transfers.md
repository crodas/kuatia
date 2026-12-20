# Transfers

## Overview

A transfer is the atomic unit of value movement in the ledger. It resolves one
of two ways: it moves postings that exist, or it creates a debit and credit
pair and consumes nothing. The balance constraint of the debit account decides
which, and [Resolve Algorithm](#resolve-algorithm) below has both paths.
Per-asset conservation holds across both sides either way.

There are two layers:

- **Intent layer**: a caller expresses movements, and each one is an amount that
  moves from one account to another. The ledger resolves these into concrete
  postings.
- **Envelope layer**: the concrete postings to consume and to create. The ledger
  uses this layer internally after resolution, and a direct caller can use it
  too.

## Movements

A movement is the fundamental unit. A caller states one as an
[`Amount`](glossary.md#amount), which carries the asset with the value:

```rust
TransferBuilder::new()
    .transfer(debit, credit, ("50.00", usd))
    .build()?
```

Each endpoint takes whatever names the account. That is an `AccountId`, a
reference to one, an `Account` row, a base `i64`, an `(id, sub)` pair, or the
account code as a string. A code that does not parse is held until `build`, the way a bad amount
is, so `build` returns a `TransferError` that carries either failure.

The stored movement holds the same thing:

```rust
struct Movement {
    from: AccountId,  // account being debited
    to: AccountId,    // account being credited
    amount: Amount,   // always positive
}
```

The amount is always positive. The sign of a posting comes from the side it
lands on, so a caller never writes one. `build` refuses an amount that is zero
or negative.

An amount serializes with its asset's definition beside the value. So a stored
movement reads back whole, and nothing has to consult the registry (ADR-0018).
The content address is the exception. It hashes the asset's id and the value
alone. So a code or a symbol that someone writes differently cannot re-identify
a transfer.

Every operation is one or more movements. The resolve step nets both sides per
(account, asset) pair, and it then covers each net from the legs the account
already holds.

## The verb

There is one verb. A payment, a deposit and a withdrawal are the same call. The
balance constraint of the account on the debit side is what tells them apart
(ADR-0022).

It takes one `amount`, which is anything that converts into an
[`Amount`](glossary.md#amount):

| Written | Means |
|---|---|
| `(500, usd)` | 500 minor units |
| `("5.00", usd)` | the written form, parsed at the asset's own scale |
| `(500, &usd)` | the same, without a clone of the handle |
| `usd.amount(500)?` | the same conversion from the asset's side |

The value comes first. A person speaks the money in that order. `usd` is an
`Arc<Asset>` from `ledger.asset(&id)`, or an `Asset` from
`ledger.list_assets()`. So nothing can name an unregistered asset.

`amount` is a method of the `Denominate` trait, which must be in scope. Both
`kuatia::prelude::*` and `kuatia_core::*` bring it. The tuple forms need no
import. A conversion that fails waits until `build`, which is the reason the `?`
sits there.

### A transfer

```rust
TransferBuilder::new()
    .transfer(debit, credit, amount)
    .build()?
```

Produces one movement:

| from | to | asset | amount |
|------|----|-------|--------|
| A | B | USD | 50 |

What resolve does with it depends on the bound each account carries:

| Account | Side of the entry | What resolve does |
|---|---|---|
| A, forbids overdraft | debit | Selects credit legs from A to cover 50, and returns the change to A. Fails with `InsufficientFunds` when they do not cover it. |
| A, no bound | debit | Selects what A holds, and mints a debit leg for whatever it does not cover. |
| A, forbids a surplus | debit | Creates a debit leg of 50 and consumes nothing. |
| B, no bound or forbids overdraft | credit | Creates a credit leg of 50. |
| B, forbids a surplus | credit | Selects debit legs from B to absorb 50, and returns the change to B. Fails when B issued less than 50. |

### The one-line form

A transfer of one movement needs no builder:

```rust
ledger.transfer(debit, credit, ("50.00", &usd), "order-91").await?;
```

The reference is not optional here. A transfer id is the hash of its content, so
two calls of the same amount between the same pair of accounts can resolve to
one envelope and the second commit then reports a replay. See [Identity](#identity-and-the-reference) below. Use
`TransferBuilder` and `ledger.commit` for a book, a value date, or more than one
movement in one atomic entry.

### A payment

Both accounts forbid overdraft, so both must hold what they spend.

```rust
ledger.transfer(alice, bob, ("50.00", &usd), "order-91").await?;
```

Resolve selects credit legs from Alice to cover 50 and creates a +50 posting on
Bob. It returns the change to Alice when the selected legs exceed 50.

### A deposit

The debit account is the boundary of the ledger, where value enters. It is an
ordinary account that permits overdraft, which means an account without the
`DEBIT_MUST_NOT_EXCEED_CREDIT` flag.

```rust
ledger.transfer(external, alice, ("100.00", &usd), "deposit-1").await?;
```

The external account holds no credit leg to spend, so resolve mints a debit leg
of 100 on it and creates a credit leg of 100 on Alice.

Conservation: those two offset each other, so step 1 cancels the pair and the
created side is empty. The consumed side is empty too, and both come to nothing.
That pair is the whole reason a funding entry conserves against nothing.

This reads the live set of the boundary account, which is the largest in the
ledger. `compact` is what bounds that read (ADR-0034).

### A withdrawal

The same call with the boundary account on the credit side.

```rust
ledger.transfer(alice, external, ("30.00", &usd), "withdrawal-1").await?;
```

Resolve selects credit legs from Alice to cover 30 and returns her change. The
external account does not take a credit leg: it consumes one of the debit legs
it issued and returns the remainder as a smaller debit leg, so its balance moves
towards zero and never past it. Past what it issued there is nothing left to
consume, and the entry is refused.

## Resolve Algorithm

The resolve step converts a `Transfer`, which is the intent, into an `Envelope`,
which holds concrete postings. It uses a two-pass algorithm:

### Pass 1: Draft the credit legs and net both sides

For each movement:
1. Create a `NewPosting { owner: to, side: Credit, amount }`. Set
   `payer: Some(from)` when `from != to`.
2. Add the amount into a net debit map, keyed by `(from, asset)`.
3. Add the amount into a net credit map, keyed by `(to, asset)`.

### Pass 2: Cover each net from the legs the account holds

A bound names the leg an account may not create, and selection is how the
account settles a net it cannot create the leg for (ADR-0034). So:

| Account | Covers a net debit by | Covers a net credit by |
|---|---|---|
| forbids overdraft | consuming its credit legs, or failing | taking a credit leg |
| forbids a surplus | taking a debit leg | consuming its debit legs, or failing |
| neither | consuming its credit legs, then minting the rest | taking a credit leg |

The drafted credit leg of pass 1 is dropped for an account that forbids a
surplus, because that account may not create one. Its net credit covers it
instead.

For each net that selection covers:

1. Filter the live set to the legs of the side the account may consume: credit
   legs for a net debit, debit legs for a net credit. An account absent from the
   loaded set counts as one that forbids overdraft, so an under-fetch refuses the
   transfer and never mints value.
2. Take them greedily largest-first, and stop once the sum meets the net. The
   store answers that prefix rather than the whole set (ADR-0037), and the
   posting id breaks a tie between two legs of equal magnitude.
3. The legs cover the net: create a change posting for the remainder, on that
   same side. Change names its own owner as its payer.
4. The legs fall short: an account with no bound mints one leg of the opposite
   side for the shortfall, and a bounded account fails with `InsufficientFunds`.

A net of 0 or below needs no work at all, so resolve skips it.

### Netting benefit

Resolve nets each side before selection, so several movements that debit the
same account share one selection pass. Take a transfer with two payments from
account A, of 50 and 30. Resolve then selects legs once for 80 rather than
twice.

## Envelope

After resolution, the result is an `Envelope`:

```rust
struct Envelope {
    consumes: Vec<PostingId>,       // postings to deactivate
    creates: Vec<NewPosting>,       // new postings to create
    account_snapshots: Vec<AccountSnapshotId>,
    book: BookId,
    metadata: Metadata,
}
```

The envelope is content-addressed. Its `TransferId` is the double-SHA-256 of its
canonical binary serialization. This gives idempotency, because a second commit
of the same envelope returns the cached receipt. It also gives tamper evidence.

## Identity and the reference

The id is the hash of the content, so two transfers with identical content **are
one transfer**. The second commit returns the receipt of the first one and
applies nothing.

A payment distinguishes itself. The postings it consumes are part of the
content, and the second payment consumes what the first one left behind. So two
payments of the same amount to the same account are two transfers, and the
caller does nothing to make that true.

A transfer that consumes nothing cannot distinguish itself. A debit account with
nothing to spend mints its posting and consumes none. So two transfers of the
same amount out of it into the same account are byte-identical, and the ledger
discards the second one as a replay. That covers the first deposit through a
fresh boundary account, and every issuance.

Set `reference` on anything that can legitimately repeat:

```rust
let top_up = TransferBuilder::new()
    .transfer(bank, alice, ("50.00", usd))
    .reference("top-up-8f21c4")   // this top-up, not the last identical one
    .build()?;
```

`ledger.transfer` takes the reference as an argument, so the one-line form
cannot omit it.

Read the other way, this is retry safety. Repeat the same reference, and a
redelivered request collapses onto the transfer it already committed. That is
the behaviour you want from a retry, and one rule covers both. The reference
lives under the reserved `REFERENCE_KEY` metadata key, so it is part of the
content address and part of the audit record.

## Booking date and value date

Two dates, and they answer different questions:

| | Set by | Means | Query with |
|---|---|---|---|
| `created_at` | the ledger at commit, or an import | the instant this entry was recorded | `from_ts` / `to_ts` |
| `value_date` | the caller, optional | the day this entry takes effect | `from_value_date` / `to_value_date` |

`created_at` is the clock the balance cache folds its tail against (ADR-0011).
A backdated one would hide a transfer behind a cache point that exists, and the
cached balance would then be silently wrong. So a caller sets it for one
purpose only, which is an import of a ledger that already recorded the entry,
and the ledger refuses a value that would cause that failure.

### Importing a history

`TransferBuilder::created_at(ms)` records the instant the source ledger
committed the entry:

```rust
let transfer = TransferBuilder::new()
    .transfer(source, customer, ("500.00", &usd))
    .reference("legacy-8841")
    .created_at(1_700_000_000_000)
    .build()?;
ledger.commit(transfer).await?;
```

The commit instant is outside the content address, so an entry imported with
its original movements, reference and value date keeps the `TransferId` it had.
That is what makes a backfill reproducible.

The ledger refuses an instant at or below the newest cache point of any
`(account, asset)` the commit touches, as
`LedgerError::CommitTimeBehindWatermark`. So an import runs into a fresh ledger,
or before the reads that build those points. The refusal is per account and it
is loud, which is the trade: the alternative is two balance reads that disagree
with no error.

One thing the guard does not cover. The event stream orders by `seq`, which is
assigned at append, so an imported transfer reaches a subscriber as a new event
whatever its commit instant. An import into a deployment with live subscribers
must account for that (ADR-0005).

See [ADR-0030](adr/0030-a-caller-supplied-commit-time.md), which amends
[ADR-0016](adr/0016-value-date-separate-from-commit-time.md).

Set a value date on an entry that belongs to a different day than the day the
ledger booked it on. A correction, a late settlement and a future-dated order
are all such entries:

```rust
let correction = TransferBuilder::new()
    .transfer(alice, bob, (amount, usd))
    .value_date(ValueDate::new(2026, 11, 20)?)
    .build()?;
```

`ValueDate` is a calendar day and not an instant, so no timezone can shift it.
`ValueDate::new` rejects a date that does not exist, which keeps the builder
method itself infallible.

The value date is part of the content address, so two entries that differ only
in the day they take effect are two transfers. That closes the duplicate trap
above for a dated entry, because a backdated funding repeats safely without a
reference.

It also means that nothing can correct a value date in place. The ledger
reverses and reposts an entry with a wrong value. A reversal carries the
original's value date, so the period the entry landed in is the period of its
reversal.

An entry with no value date takes effect on the day of its commit. It falls
outside an explicit value-date window rather than inside every one.

See [ADR-0016](adr/0016-value-date-separate-from-commit-time.md).

## Transfer Builder

The `TransferBuilder` gives a fluent API for the construction of a transfer:

```rust
let transfer = TransferBuilder::new()
    .transfer(alice, bob, (1000, usd))
    .transfer(alice, fees, (25, usd))
    .book(sales_book)
    .metadata(metadata)
    .build()?;
```

One transfer can hold several movements, and all of them run atomically. A
transfer with several movements is a compound journal entry. See
[journaling.md](journaling.md).

Both movements above debit `alice`, and resolve selects once for 1025. The
order of the movements does not matter, because the movements of one transfer
are simultaneous. That is also the limit of a compound entry: no movement can
spend what another movement of the same entry creates. A transfer that credited
`alice` and then debited her for more than she already holds fails with
`InsufficientFunds`. Reach for [a batch](#a-batch-of-transfers) for that.

## Splitting one amount between parties

A split of one amount between several parties is a compound entry, and the hard
part is the remainder. One hundred minor units into three equal shares is
thirty-three each and one left over. Drop it and the entry destroys value, give
it to everyone and the entry creates value, and the conservation check refuses
both.

`kuatia_core::allocate` holds that rule, so a caller never writes it:

```rust
use kuatia_core::allocate;

// 70 / 20 / 10, and the parts always sum to the fee exactly.
let parts = allocate(&fee, &[70, 20, 10])?;

let mut builder = TransferBuilder::new();
for (account, part) in [alice, bob, carol].into_iter().zip(parts) {
    builder = builder.transfer(payer, account, part);
}
let transfer = builder.reference("fee-split").build()?;
```

The rule is largest remainder: each party takes the floor of its share, and the
minor units left over go one each to the parties whose dropped fraction was
largest, ties broken by position. So the parts sum to the total exactly, each
part is within one minor unit of its exact share, no part is ever negative, and
the same input always gives the same split.

There is no split verb. `transfer` stays the only one (ADR-0022), so the caller
writes the loop above and the library owns the arithmetic. An empty weight list,
a list of zeroes and an amount below zero are refused rather than answered. See
[ADR-0033](adr/0033-an-exact-split-by-weight.md).

## Commit Path

```
Transfer → resolve → Envelope → validate → atomic store commit → Receipt
```

Resolution is read-only. `commit(transfer)` resolves, validates in the pure
core, then hands the result to `CommitStore::commit_envelope`. That is one
transaction, and it spends the consumed postings, inserts the created ones,
stores the transfer and appends the event.

The transaction re-checks double-spend, and freeze and close, inside itself. So
those guards are strict rather than best-effort (ADR-0012). It reads no balance,
because both balance bounds hold from the content of the envelope and the pure
core settles them (ADR-0034).

`ledger.commit_envelope(envelope)` takes the same path for an envelope that you
already hold. A hand-built multi-asset envelope, an FX envelope and a reversal
are all such envelopes, and `reverse()` uses this method. There is one commit
path.

## A batch of transfers

`ledger.commit_all(&transfers)` commits several transfers as one atomic unit,
applied in the order given.

```rust
let receipts = ledger
    .commit_all(&[
        TransferBuilder::new()
            .transfer(bank, alice, (1000, usd))
            .reference("funding")
            .build()?,
        TransferBuilder::new()
            .transfer(alice, bob, (1000, usd))
            .reference("payment")
            .build()?,
    ])
    .await?;
```

The movements of one transfer are simultaneous. The transfers of a batch are
sequential. A batch adds order to the atomic unit, and that is the whole
difference between the two.

| | One transfer, many movements | A batch of transfers | A report of independent commits |
|---|---|---|---|
| Journal entries | one | one per transfer | one per transfer |
| Legs | simultaneous | sequential | sequential |
| Id, value date, book, reference | one of each | one per transfer | one per transfer |
| A leg can spend an earlier leg's output | no | yes | yes |
| Store transactions | one | one | one per transfer |
| Reversible per leg | no | yes | yes |
| A refusal costs | the whole entry | the whole batch | that transfer alone |

Order makes the hop above legal, and the posting model stays as it is. Transfer
`k` resolves against the state transfers `0` to `k-1` produce, and the store
applies them in that order inside one transaction. So by the time the payment
runs, the funding has written its rows, and the posting the payment consumes
names a posting that is committed.

Reach for one transfer unless an account that forbids overdraft must pay an
asset it does not already hold. A currency exchange between two parties never
needs more, fees included, because each side pays in the currency it holds and
receives the other one. A batch is for the shape that does need more, and for a
leg that needs its own value date or its own reversal. It is also for the cost:
one commit is one store transaction.

A rejected leg discards the whole batch, the legs before it included.
`LedgerError::BatchRejected` names the position of the leg at fault and carries
the error it would have produced on its own. A leg that breaches the balance
floor part way through is refused as well. That holds even when a later leg
would put the account back above it, because every leg is its own journal entry.

`MAX_BATCH_TRANSFERS` caps the length of one batch. `workflow::run_transfers`
stays for a longer sequence, and for the case where the progress of the earlier
legs must survive a later failure. It commits one transfer at a time and
reverses in LIFO order, which is compensation and not atomicity.

See [ADR-0024](adr/0024-an-atomic-batch-of-transfers.md).

### A report of independent commits

`ledger.commit_each(&transfers)` commits each transfer on its own and returns
one outcome per input:

```rust
let outcomes = ledger
    .commit_each(&[
        TransferBuilder::new().transfer(bank, alice, (1000, usd)).reference("a").build()?,
        TransferBuilder::new().transfer(bank, bob, (2500, usd)).reference("b").build()?,
    ])
    .await;

for (index, outcome) in outcomes.iter().enumerate() {
    match outcome {
        Ok(receipt) => println!("{index} committed as {:?}", receipt.transfer_id),
        Err(err) => println!("{index} refused: {err}"),
    }
}
```

The vector holds one entry per input, in input order and of the same length. A
refusal stops none of the others. Reach for this when the transfers share
nothing, so that one account with no funds does not cost the rest.

There is no outer `Result`, because no failure of the call is global. A store
that stops answering reports itself on every entry. An empty slice commits
nothing and reports nothing, where `commit_all` refuses one as `EmptyBatch`,
because an atomic unit of no transfers names no state. Write
`.into_iter().collect::<Result<Vec<_>, _>>()` for the first error instead of
the whole report.

No cap applies here. The cap on a batch bounds how long one transaction holds
the account-head locks of every leg, and this verb holds one transaction at a
time. That is also the cost: one `fsync` per transfer on SQLite, and one round
trip per transfer on PostgreSQL.

A transfer can still spend what an earlier one delivered, for a different
reason than in a batch. The funding is committed by the time the payment
resolves, so the payment consumes a posting that is really there and no overlay
is involved.

Three verbs now cover three shapes. One transfer is one event with simultaneous
legs. `commit_all` is one event with ordered legs. `commit_each` is many events
that share nothing. `workflow::run_transfers` is the fourth case: many events
where a later failure must undo the earlier ones.

See [ADR-0027](adr/0027-a-report-of-independent-commits.md).

### Compaction

An entry of the ledger's own, and not of a caller's intent, so it has no movements and no builder verb:

```rust
let receipt = ledger.compact(&external, usd).await?;
```

It consumes the live postings of one `(account, asset)` and creates one posting of their net sum. `None` comes back when there are fewer than two to fold. It moves no money, and it commits through the same path a transfer does. See the compaction section of [architecture.md](architecture.md#compaction).

## Reversal

`reverse(transfer_id)` creates a compensating envelope that:
1. Consumes the postings that the original transfer created
2. Recreates the postings that the original transfer consumed

This undoes the operation and keeps the full audit trail. The ledger deletes no
posting.

## Validation

Every envelope goes through `validate_and_plan()` before the ledger applies it.
These are the validation steps:

1. Non-empty (must consume or create at least one posting)
2. No duplicate consumed PostingIds
3. All consumed postings exist in the immutable table. A `Posting` carries no
   state, so the commit transaction's own delete gives double-spend safety, and
   validation does not
4. All referenced accounts exist, not frozen, not closed
5. Account snapshot pinning (if provided)
6. Book policy (if a book is loaded): the book allows the referenced assets,
   accounts and flags
7. Per-asset conservation, in two steps. Step 1 cancels the created legs that
   offset each other, so a funding entry's minted pair is gone before anything
   is summed. Step 2 sums both sides and compares them as amounts, which carries
   the asset and the direction into the comparison
8. A created leg lands only on an account that may create that direction. A
   magnitude needs no check, because an amount carries its direction and its
   magnitude is never negative. An account that forbids overdraft creates
   no debit leg, and one that forbids a surplus creates no credit leg. That pair
   of rules is the whole of both balance bounds, and neither reads a balance
   (ADR-0034)

Every step runs in the pure core, before the write and against the content of
the envelope alone. `store.commit_envelope(..)` then applies the effects in one
transaction, and that transaction holds the guards for the state an envelope
cannot carry:

- Double-spend. The delete of a consumed live posting is the atomic
  single-winner claim, and it is the whole proof that an account held what the
  entry spends.
- Freeze and close.

It reads no balance. Step 8 settles both bounds from the legs the entry creates,
and a stateless rule has no time-of-check window, so neither bound needs the
account lock to be correct (ADR-0034). Two transfers cannot both pass and
together push an account past a bound, because neither can create the leg that
would do it and the claim on a row has one winner (ADR-0012). A crash leaves no
half-applied state, so there is no write-ahead record and no recovery. See
`crates/kuatia/tests/concurrency.rs` for the asserted guarantees, and
[architecture.md](architecture.md).

See [architecture.md](architecture.md) for details on each check.
