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
movement reads back whole, and nothing has to consult the registry (ADR-0021).
The content address is the exception. It hashes the asset's id and the value
alone. So a code or a symbol that someone writes differently cannot re-identify
a transfer.

Every operation is one or more movements. The resolve step aggregates the net
debit per (account, asset) pair, and it then selects postings for a pair that
owes value and forbids overdraft.

## The verb

There is one verb. A payment, a deposit and a withdrawal are the same call. The
balance constraint of the account on the debit side is what tells them apart
(ADR-0025).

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

What resolve does with it depends on account A alone:

| A forbids overdraft | What resolve does |
|---|---|
| yes | Selects postings from A to cover 50, and returns the change to A. Fails with `InsufficientFunds` when the postings do not cover it. |
| no | Creates a -50 posting on A and consumes nothing. |

Either way it creates a +50 posting on B.

### The one-line form

A transfer of one movement needs no builder:

```rust
ledger.transfer(debit, credit, ("50.00", &usd), "order-91").await?;
```

The reference is not optional here. A transfer id is the hash of its content,
and a debit account that permits overdraft consumes nothing. So two calls of the
same amount between the same pair of accounts are one transfer, and the second
commit reports a replay. See [Identity](#identity-and-the-reference) below. Use
`TransferBuilder` and `ledger.commit` for a book, a value date, or more than one
movement in one atomic entry.

### A payment

Both accounts forbid overdraft, so both must hold what they spend.

```rust
ledger.transfer(alice, bob, ("50.00", &usd), "order-91").await?;
```

Resolve selects postings from Alice to cover 50 and creates a +50 posting on
Bob. It returns the change to Alice when the selected postings exceed 50.

### A deposit

The debit account is the boundary of the ledger, where value enters. It is an
ordinary account that permits overdraft, which means an account without the
`DEBIT_MUST_NOT_EXCEED_CREDIT` flag.

```rust
ledger.transfer(external, alice, ("100.00", &usd), "deposit-1").await?;
```

The external account proves nothing, so resolve creates a -100 posting on it
and a +100 posting on Alice, and it consumes nothing.

Conservation: created sum = -100 + 100 = 0. Consumed sum = 0. Both sides
balance (ADR-0026).

This reads no postings at all. The boundary account holds the largest live set
in the ledger, and nothing in the deposit path touches it.

### A withdrawal

The same call with the boundary account on the credit side.

```rust
ledger.transfer(alice, external, ("30.00", &usd), "withdrawal-1").await?;
```

Resolve selects postings from Alice to cover 30, creates a +30 posting on the
external account, and returns the change to Alice.

## Resolve Algorithm

The resolve step converts a `Transfer`, which is the intent, into an `Envelope`,
which holds concrete postings. It uses a two-pass algorithm:

### Pass 1: Create output postings and aggregate debits

For each movement:
1. Create a `NewPosting { owner: to, asset, value: amount }`. Set
   `payer: Some(from)` when `from != to`.
2. Add the movement's amount into a net debit map, keyed by `(from, asset)`.

### Pass 2: Pay each debit

Selection exists to prove that an account holds what it owes, so only an account
with a floor runs it (ADR-0026).

For each `(account, asset)` pair where the net debit is above 0:

1. Read the flag of the account. An account absent from the loaded set counts as
   one that forbids overdraft, so an under-fetch refuses the transfer and never
   mints value.
2. The account permits overdraft, which means it has no
   `DEBIT_MUST_NOT_EXCEED_CREDIT` flag. Then create one **debit leg** for the
   whole net debit and consume nothing. This reads no postings.
3. The account forbids overdraft. Then query its live postings for that asset.
   - The credit postings cover the net debit: run a greedy largest-first
     selection and compute `change = selected sum - net debit`. Create a change
     posting for a change above 0, which returns the remainder to the account as
     a credit leg.
   - The credit postings do not cover it: fail with `InsufficientFunds`.

A pair with a net debit of 0 or below needs no work at all, so resolve skips it.

### Aggregation benefit

Resolve aggregates the debits before selection, so several movements that debit
the same account share one selection pass. Take a transfer with two payments
from account A, of 50 and 30. Resolve then selects postings once for 80 rather
than twice.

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

A transfer that consumes nothing cannot distinguish itself. A debit account
that permits overdraft mints its posting and spends none. So two transfers of
the same amount out of it into the same account are byte-identical.
The ledger discards the second one as a replay. That covers every deposit and
every issuance.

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
| `created_at` | the ledger, at commit | the instant this entry was recorded | `from_ts` / `to_ts` |
| `value_date` | the caller, optional | the day this entry takes effect | `from_value_date` / `to_value_date` |

A caller cannot set `created_at`, and that is deliberate. It is the clock that
the balance cache folds its tail against (ADR-0013). A backdated one would hide
a transfer behind a cache point that exists, and the cached balance would then
be silently wrong.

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

See [ADR-0019](adr/0019-value-date-separate-from-commit-time.md).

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

## Commit Path

```
Transfer → resolve → Envelope → validate → atomic store commit → Receipt
```

Resolution is read-only. `commit(transfer)` resolves, validates in the pure
core, then hands the result to `CommitStore::commit_envelope`. That is one
transaction, and it spends the consumed postings, inserts the created ones,
stores the transfer and appends the event.

The transaction re-checks double-spend, freeze and close, and the balance floor
and ceiling inside itself. So those guards are strict rather than best-effort
(ADR-0015).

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

| | One transfer, many movements | A batch of transfers |
|---|---|---|
| Journal entries | one | one per transfer |
| Legs | simultaneous | sequential |
| Id, value date, book, reference | one of each | one per transfer |
| A leg can spend an earlier leg's output | no | yes |
| Store transactions | one | one |
| Reversible per leg | no | yes |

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

See [ADR-0029](adr/0029-an-atomic-batch-of-transfers.md).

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
7. Per-asset conservation: `sum(consumed) == sum(created)`
8. Negative postings forbidden only on an account that forbids overdraft, which
   is an account with the `DEBIT_MUST_NOT_EXCEED_CREDIT` flag. An account that
   permits overdraft can hold one
9. Balance-constraint enforcement. For an account that forbids overdraft, the
   projected balance stays `>= 0`. For an account that forbids a surplus, which
   is one with the `CREDIT_MUST_NOT_EXCEED_DEBIT` flag, it stays `<= 0`

Steps 1-7 run in the pure core before the write. `store.commit_envelope(..)`
then applies the effects in one transaction, and that transaction re-checks the
stateful guards inside itself. The guards are:

- Double-spend. The delete of a consumed live posting is the atomic
  single-winner claim.
- Freeze and close.
- The floor and the ceiling of an account that carries one, which is steps 8
  and 9. Each is one exact aggregate over the post-commit live rows. An account
  with neither flag is not read at all.

The checks and the writes share the transaction, so a balance bound is
**strict** and not best-effort. Two transfers cannot both pass and together push
an account past it (ADR-0015, which supersedes the best-effort floor of
the dumb-storage saga recovery). A
crash leaves no half-applied state, so there is no write-ahead record and no
recovery. See `crates/kuatia/tests/concurrency.rs` for the asserted guarantees,
and [architecture.md](architecture.md).

See [architecture.md](architecture.md) for details on each check.
