# Architecture Decisions

## UTXO (Unspent Transaction Output)-Style Postings

The ledger stores value as **postings**. Each posting is a quantity of a single
asset on one side of the book, and exactly one account owns it. A
[`Direction`](glossary.md#direction) on its amount says whether the entry is a
debit or a credit, and
the amount is a magnitude. The stored sign comes from the side, and no caller
states it beside the value. A credit leg is value the account controls. A debit leg
covers an issuance, an external flow, an overdraft, or a system balance. A
transfer either moves credit postings that exist, or creates a debit leg beside
the credit legs it funds. [Posting Selection](#posting-selection) below says
which account gets which.

An account balance is the sum of the live, unspent postings for that (account,
asset) pair. There is no mutable balance field, so nothing can drift out of
step.

A posting never moves between accounts. An entry consumes the postings of the
payer and creates new postings for the payee, so value moves because one row
leaves the live set and other rows enter it. Nothing updates the owner of a
posting, or its amount: the write path inserts and deletes a `live_postings`
row, and the immutable `postings` record keeps every row forever. So a consumed
posting is spent and not lost, and the audit trail stays complete.

An entry names the postings it consumes and the postings it creates, so it
carries its own proof. Three constraints hold per asset: it destroys no value
and creates none, an entry that consumes nothing creates legs that cancel, and
the accounts it touches net to zero. The [glossary](glossary.md#utxo-model)
states all of them, and [how double entry works](double-entry.md) takes the
netting over the whole live set, where it is the trial balance.

## Pure Core / Async Layer Separation

```mermaid
graph LR
    subgraph "kuatia-core (pure, sync, no IO)"
        V[validate_and_plan]
        S[resolve_envelope]
        H[hash / transfer_id]
        T[Types & ToBytes]
    end
    subgraph "kuatia (async, IO)"
        L[Ledger]
        ST[Store sub-traits]
        W[workflow::run_transfers]
    end
    L --> V
    L --> S
    L --> ST
    W --> L
```

**kuatia-core** holds all the validation logic. It has no IO, no async runtime
and almost no dependency. Golden vectors can test it, a replay is deterministic,
and it embeds in a `no_std` environment.

**kuatia** adds the async `Store` trait, which it uses as `dyn Store` through a
trait object, and the commit engine. The `Ledger` struct is non-generic and
holds an `Arc<dyn Store>`.

This separation keeps the auditable heart of the system deterministic, and a
test can reach it on its own.

## Store Sub-Trait Architecture

The `Store` trait is a composite of focused sub-traits, and each one owns a
single domain. A transfer commits atomically through `CommitStore`, by
`commit_envelope` or `commit_transition`. The other posting and account write
methods are **simple instructions** that a read or a setup step uses. Each one
applies one update and returns the number of affected rows, or an IO error. No
method interprets that count.

```mermaid
classDiagram
    class AccountStore {
        +get_accounts(ids)
        +get_accounts(ids)
        +create_account(account)
        +get_account_history(id)
        +list_accounts()
    }
    class PostingStore {
        +get_postings(ids)
        +get_postings_by_account(account, sub?, scope, state)
        +get_posting_states(ids)
        +live_balances(keys)
        +query_postings(query)
    }
    class TransferStore {
        +get_transfer(id)
        +get_transfers_for_account(account)
        +query_transfers(query)
    }
    class CommitStore {
        +commit_envelope(request) CommitOutcome
        +commit_transition(next, event) TransitionOutcome
    }
    class EventStore {
        +append_event(event)
        +get_events_since(after_seq, limit)
    }
    class BookStore {
        +create_book(book)
        +get_book(id)
        +list_books()
    }
    class BalanceProjectionStore {
        +append_balance_projection(account, asset, balance, watermark)
        +get_closest_balance_projections(keys, as_of)
    }
    class Store {
        <<composite>>
    }
    Store --|> AccountStore
    Store --|> PostingStore
    Store --|> TransferStore
    Store --|> CommitStore
    Store --|> EventStore
    Store --|> BookStore
    Store --|> BalanceProjectionStore
```

`CommitStore::commit_envelope` commits a whole transfer atomically, so there is
one atomic commit boundary. The store enforces the stateful guards inside that
transaction, which are double-spend, and freeze and close. It reads no balance,
because a bound is a rule about the leg an account may create, and the pure core
settles that from the envelope alone (ADR-0034). The pure core validates
everything else first.

Validation and the resolve decision live in the Ledger and in `kuatia-core`. A
sum of an account's live postings is the one thing a backend can do itself,
through `PostingStore::live_balances`. The amount columns are native, so the sum
is exact either way (ADR-0013).

## Atomic Commit

`commit(transfer)` resolves the intent into a concrete envelope, and that step
is read-only. It validates the envelope against the loaded state in the pure
core. It then hands the validated effects to `store.commit_envelope(..)`, which
applies them in one transaction.

```mermaid
sequenceDiagram
    participant C as Caller
    participant L as Ledger
    participant S as Store

    C->>L: commit(transfer)
    L->>L: resolve(transfer) → envelope   [read-only]
    L->>L: load + validate_and_plan()     [pure core]
    L->>S: commit_envelope(consume, create, record, involved, event)
    Note over S: one transaction:<br/>idempotency check, freeze/close,<br/>double-spend (delete-affected-count),<br/>then apply
    S-->>L: Committed | AlreadyCommitted | Rejected
    L-->>C: Receipt (or mapped error)
```

Inside the transaction the store first checks idempotency, and a transfer that
is already stored returns its receipt. The store then holds the guards for the
state an envelope cannot carry:

- The consumed postings must still be live. The delete-affected-count is the
  atomic single-winner claim, and it is the whole proof that an account held
  what the entry spends.
- The involved accounts must not be frozen and must not be closed.

It reads no balance. A bound follows from the legs the account can own, which
the pure core settles from the envelope alone (ADR-0034).

A domain rejection is a typed `CommitRejection`, and the ledger maps it to a
`LedgerError`. The store applies nothing on a rejection.

The write is all-or-nothing, so a crash either applied the whole commit or none
of it. There is no write-ahead record and no `recover()` step. An account
transition has the same shape, whether it is a freeze, an unfreeze or a close.
`commit_transition` appends the new version and its lifecycle event in one
transaction.

This design replaced an earlier saga pipeline. A saga is the right tool for a
workflow that spans resources which cannot share a transaction, such as several
services or a sharded store. Here every step sat behind one transactional store,
so one ACID transaction was the simpler and stricter primitive. If a backend
ever shards its data, the saga returns *inside* that backend's `commit_envelope`
and not in the ledger core. See [ADR-0012](adr/0012-atomic-storage-commit.md),
under "When a saga is the right tool".

`reverse()` builds a reversal envelope and runs the same `commit_envelope` path.
Several transfers compose into an all-or-nothing workflow through
`workflow::run_transfers`. That runner commits them in order, and on a failure
it reverses the committed ones in last-in-first-out order.

## Content-Addressed Transfers

`TransferId` is the double-SHA-256 of a transfer's canonical binary
serialization. This serves two purposes:

- **Idempotency**: a second commit of the same transfer returns the cached
  receipt rather than a second apply.
- **Tamper evidence**: any change to a transfer's data changes its ID.

Every domain type implements deterministic binary serialization through the
`ToBytes` trait. The encoding is big-endian with a version prefix,
`CANONICAL_VERSION = 6`.

## Append-Only Account Versioning

The ledger never modifies an account in place. Each account mutation appends a
new snapshot with a `version` field one higher than the last, and the version
starts at 1 on creation. A freeze, an unfreeze, a close and a flags change are
all such mutations.

Note that a transfer does **not** bump an account version. The ledger derives a
balance from the postings and does not store it on the account.

The store enforces that each new version is exactly `current + 1`, which
prevents a gap and prevents an overwrite. `account_history()` queries the full
version history.

## Account Snapshot Pinning

A transfer can carry `AccountSnapshotId` values. Each one is a pair of
`(AccountId, snapshot_hash)`, and it records the account version that the
transfer validated against.

During validation, when a caller provides snapshots, the ledger hashes the
current account state and compares the two. A mismatch produces
`AccountVersionMismatch`. This prevents a TOCTOU race, which is Time-Of-Check to
Time-Of-Use, where something mutates an account between the load and the apply.

The `commit()` convenience method fills in the snapshots when a caller provides
none.

## Per-Asset Conservation

Here is the conservation invariant. For each asset, the sum of the consumed
posting values must equal the sum of the created posting values.

A conservation boundary is **per asset only**. The `book` field on a transfer
and on an account is a transfer policy scope, and it names which accounts and
assets can participate. It does not affect conservation enforcement. It does not
partition balances. It is not a tenancy boundary
([glossary](glossary.md#books-are-not-a-tenancy-boundary)).

## Account Balance Constraint

A bound states which leg an entry may create on the account, and nothing else:

| Flag | Creates a debit leg | Creates a credit leg | Balance that follows |
|------|---------------------|----------------------|----------------------|
| unset (default) | yes | yes | unbounded in both directions |
| `DEBIT_MUST_NOT_EXCEED_CREDIT` | no | yes | `>= 0` |
| `CREDIT_MUST_NOT_EXCEED_DEBIT` | yes | no | `<= 0` |
| floor with ceiling | refused at creation | refused at creation | n/a |

The balance is a consequence of the rule, and no balance read enforces it.

`DEBIT_MUST_NOT_EXCEED_CREDIT` forbids a created debit leg, so every live
posting the account owns is a credit leg whose magnitude is never negative.
Their sum cannot fall below zero. The account pays by consuming those legs and
taking back the change.

`CREDIT_MUST_NOT_EXCEED_DEBIT` is the exact mirror. It forbids a created credit
leg, so the account owns debit legs only and its balance cannot rise above zero.
It absorbs a credit by consuming one of the debit legs it issued, which is how a
withdrawal reaches the boundary of the ledger. An earlier record said that was
impossible, and
[ADR-0034](adr/0034-a-bound-is-a-rule-about-a-leg.md) reverses it.

`create_account` refuses both flags at once, because the pair forbids both
created legs and leaves an account that could create none.

By default the ledger allows overdraft. Such an account consumes the credit legs
it holds and mints one debit leg for whatever they do not cover, so a funding
entry from an account with nothing mints the whole debit and the envelope
conserves value as zero against zero. A credit-line limit is an application
concern, and the ledger does not enforce one.

Use `Account::debit_must_not_exceed_credit(id)` and
`Account::credit_must_not_exceed_debit(id)` to set a flag, and
`Account::forbids_overdraft()` and `Account::forbids_surplus()` to query one.

## The Balance Bounds Under Concurrency

A balance bound used to be write-skew waiting to happen. Two concurrent
transfers could each pass a snapshot validation and together push a balance past
the bound, so ADR-0012 moved the check inside the commit transaction and
ADR-0013 made it one exact aggregate there.

ADR-0034 removes the hazard instead of guarding it. A bound names the leg an
account may create, which the pure core settles from the content of one
envelope, so there is no state to read and no window between the check and the
write. Two concurrent transfers cannot together push an account past a bound,
because neither can create the leg that would do it.

What is left under contention is the claim on a row. Two entries that consume
the same live posting race on the delete, and one of them is rejected as a
double spend. That race is what [compaction](#compaction) bounds, because it
shrinks the set every concurrent entry is claiming from.

## What a Read Guarantees

Every read is account scoped (ADR-0020), and none of them takes a transaction. So a read beside a concurrent commit is eventually consistent, and this section states what that means rather than leaving it to be inferred.

| Read | What it is | What a concurrent commit can do to it |
|---|---|---|
| `balance_exact` | One exact `SUM()` over the live rows of one `(account, asset)` | Nothing. The sum is one statement, so it sees the state before the commit or the state after it |
| `balance`, `balance_as_of`, `turnover` | A cache-point read plus a folded tail, which is two statements | A commit between them is visible to the second and not the first. The answer is still a state the ledger held, and it may be older than the newest one |
| `balances`, `holdings`, `list_subaccounts` | Several reads, one per subaccount or asset | Each is its own instant, so the set can mix instants. Two entries need not be from one moment |
| `postings`, `history`, `query_transfers`, `query_postings` | Paged reads ordered by a key | A commit during the paging can add a row the walk has passed, or move one into a page already read |

The guarantee each read does give is that it answers from committed state. A commit is one store transaction (ADR-0012), so no read observes half of one: a posting is live or spent, never both, and a transfer is recorded with every posting it created or with none.

The invariant the module holds is that `balance` equals `balance_exact` once no commit is in flight. A cache point shortens the tail and never decides the answer, so correctness never depends on one (ADR-0011).

An application that needs two figures from one instant takes that above the library. A read model off the event stream (ADR-0005) is where a consistent cross-account view belongs, because it can hold a snapshot and this ledger cannot.

## No Sequential Hash Chain

An earlier design linked each transfer to the one before it through a hash
chain, which enforced a total order. The design dropped the chain for these
reasons:

- UTXO double-spend prevention already stops a reorder attack, because nothing
  can consume a posting twice.
- A content-addressed transfer ID gives tamper evidence and needs no chain.
- Append-only account versioning stops the manipulation of an account state.
- The chain was a **concurrency bottleneck**, because every transfer had to wait
  for the hash of the one before it.

## Posting Selection

The intent layer hides the UTXO complexity from a caller. Every operation is one
or more movements, and each one is an [`Amount`](glossary.md#amount) that moves
from one account to another. The builder splits each movement into the
`Movement { from, to, asset, amount }` that the resolve step reads.

The resolve step nets both sides per (account, asset) pair across all the
movements: a net debit on each source, and a net credit on each destination.
Then it covers each net from the legs the account already holds.

A net is covered by selection only when the account may not create the leg that
would settle it. So an account that forbids a surplus settles a debit by taking
a debit leg and reads no live set, and every other account settles a credit by
taking a credit leg and reads none either. The other two cases select:

1. Filter the live set to the legs of the side the account may consume: credit
   legs to cover a debit, debit legs to absorb a credit.
2. Sort by value, highest first, and break a tie by posting id.
3. Add values until the sum meets or passes the net.

Steps 1 and 2 are what the store is told, and not what it is asked to undo
afterwards. The read takes one `Amount` as its cover: its direction is that side
and its magnitude is that net (ADR-0037). A backend answers the shortest
magnitude-descending prefix whose legs reach it, or every eligible leg when they
reach less (ADR-0037). The SQL backend seeks `idx_live_cover` for it, which is an
equality on the direction column and an order on the magnitude (ADR-0038).

If the sum passes the net, the resolve step creates a **change posting** that
returns the remainder on that same side. This is exactly like a change output in
Bitcoin, and the change names its own owner as its payer so a turnover read can
tell it from a leg the account issued.

If the sum falls short, an account with no bound mints one leg of the opposite
side for the remainder, and a bounded account fails with `InsufficientFunds`. An
account absent from the loaded set counts as one that forbids overdraft, so an
under-fetch refuses the transfer and never creates value.

Netting before selection means that several movements which debit the same
account share one selection pass. So the resolver cannot select the same posting
twice.

## Posting Lifecycle

A posting is live while the live index holds it. It is spent once the atomic
commit deletes it from that index. So its state follows from one membership
question, and the posting never stores it:

```mermaid
stateDiagram-v2
    [*] --> Live: commit creates it
    Live --> Spent: commit consumes it
```

| State | Spendable | In balance | Description |
|-------|-----------|------------|-------------|
| **Live** | Yes | Yes | Available for consumption |
| **Spent** | No | No | Consumed. Kept for audit trail (void) |

The ledger deletes a consumed posting from the live index and never from the
immutable record, so the history stays complete. There is no intermediate
reserved state. The commit transaction's own delete is the single-winner claim,
which is the reason nothing needs to hold a posting between a check and a write.
See [ADR-0014](adr/0014-one-live-set-no-reservations.md).

## Compaction

Selection breaks a balance into postings, and nothing puts them back. An account that permits overdraft is the worst case. Resolve never selects for it, so it mints a posting on every debit and spends none, and nothing consumes what it already holds. The two signs never cancel. Every read that sums or lists the set pays for the growth.

`ledger.compact(account, asset)` consumes the live set of one `(account, asset)` and creates one posting of its net sum.

```
external USD live: {-100, -250, +50, -40, +10}
  compact(external, USD)
    consumes all five
    creates  one posting of -330
```

A compaction moves no money, so no balance read changes its answer. It is an ordinary journal entry through the one commit path. So it is content addressed, the freeze and close guards apply, and `reverse` undoes it. A net of zero creates no posting and leaves the live set empty. `compaction_limit` caps one call, so a long-neglected account converges over several.

Two routes run it. A caller runs the method. The background task that a balance read already spawns for the cache point also folds, when the live set is at `compaction_threshold`. Both are best effort. A concurrent spend of a posting the fold chose makes the double-spend guard reject the entry. Nothing is applied, and the next run folds what is left. See [ADR-0021](adr/0021-compaction-of-an-accounts-live-postings.md).

The fold does not run inside `resolve`. A fold of a credit against an account's offsets on every transfer would make two concurrent transfers consume the same rows, and one of them would be rejected on an account that every one of them touches. ADR-0034 accepts that race for the legs selection does consume, and compaction is what keeps the set it claims from small.

## Multi-Transfer Composition

One commit is already atomic in the store. So a composition of several transfers
into one all-or-nothing workflow needs only a thin runner, and not a saga
machine. An FX trade and a multi-leg settlement are both such a workflow.

`workflow::run_transfers` commits the transfers in order. On the first failure
it reverses the receipts it already committed, in last-in-first-out order,
through `ledger.reverse(..)`:

```rust
use kuatia::workflow::run_transfers;

let ledger: Ledger = /* ... */;
let receipts = run_transfers(&ledger, &[
    TransferBuilder::new().transfer(bank, alice, ("100.00", &usd)).build()?,
    TransferBuilder::new().transfer(alice, bob, ("40.00", &usd)).build()?,
])
.await?;
```

If the second transfer fails, the runner reverses the first one and returns the
original error. A reversal that fails surfaces as
`LedgerError::CompensationFailed`.

`Ledger::commit_each` is the runner without the unwind. It commits each
transfer on its own and returns one `Result` per input, so a refusal costs that
transfer and nothing else. Use it when the transfers share nothing, and the
runner when a later failure must undo the earlier legs. See
[ADR-0027](adr/0027-a-report-of-independent-commits.md).

### Reversal

`reverse()` creates a compensating transfer. It consumes the postings that the
original created and recreates the postings that the original consumed. So it
undoes the operation and keeps the full audit trail.
