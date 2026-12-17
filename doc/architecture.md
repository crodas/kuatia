# Architecture Decisions

## UTXO (Unspent Transaction Output)-Style Postings

The ledger stores value as **postings**. Each posting is a quantity of a single
asset on one side of the book, and exactly one account owns it. A
[`Side`](glossary.md#side) says whether the entry is a debit or a credit, and
the amount is a magnitude. The stored sign comes from the side, and no caller
states it beside the value. A credit leg is value the account controls. A debit leg
covers an issuance, an external flow, an overdraft, or a system balance. A
transfer either moves credit postings that exist, or creates a debit leg beside
the credit legs it funds. [Posting Selection](#posting-selection) below says
which account gets which.

An account balance is the sum of the live, unspent postings for that (account,
asset) pair. There is no mutable balance field, so nothing can drift out of
step.

The ledger marks a consumed posting as inactive and never deletes it. So the
audit trail stays complete.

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
        +get_account(id)
        +get_accounts(ids)
        +create_account(account)
        +get_account_history(id)
        +list_accounts()
    }
    class PostingStore {
        +get_postings(ids)
        +get_postings_by_account(account, sub?, asset?, filter)
        +get_posting_states(ids)
        +live_balance(account, asset)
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
        +get_closest_balance_projection(account, asset, as_of)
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
transaction, which are double-spend, freeze and close, and the balance floor
and ceiling. The pure core validates everything else first.

Validation and the resolve decision live in the Ledger and in `kuatia-core`. A
sum of an account's live postings is the one thing a backend can do itself,
through `PostingStore::live_balance`. The amount columns are native, so the sum
is exact either way (ADR-0016).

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
    Note over S: one transaction:<br/>idempotency check, freeze/close,<br/>double-spend (delete-affected-count),<br/>balance floor and ceiling, then apply
    S-->>L: Committed | AlreadyCommitted | Rejected
    L-->>C: Receipt (or mapped error)
```

Inside the transaction the store first checks idempotency, and a transfer that
is already stored returns its receipt. The store then re-checks the three
stateful guards strictly:

- The consumed postings must still be live. The delete-affected-count is the
  atomic single-winner claim.
- The involved accounts must not be frozen and must not be closed.
- The projected balance of an account that forbids overdraft must stay at zero
  or above. Rust sums it from the live rows.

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
and not in the ledger core. See [ADR-0015](adr/0015-atomic-storage-commit.md),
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

The single per-account balance constraint is the `AccountFlags` bit
`DEBIT_MUST_NOT_EXCEED_CREDIT`:

| Flag | Balance | Negative postings |
|------|---------|-------------------|
| unset (default) | unbounded in both directions | Yes |
| `DEBIT_MUST_NOT_EXCEED_CREDIT` | `>= 0` | No |
| `CREDIT_MUST_NOT_EXCEED_DEBIT` | `<= 0` | Yes |
| `BALANCE_MUST_NET_TO_ZERO` | `== 0` | Yes |
| floor with ceiling, or the clearing rule with either | refused at creation | n/a |

By default the ledger allows overdraft. Selection exists to prove that an
account holds what it owes, so an unbounded account proves nothing. Resolve
creates one **debit leg** for its whole debit, and it consumes none of the
postings it holds. The ledger then records the transfer, if it conserves value
per asset, and nothing consumed against nothing created does (ADR-0026). A
credit-line limit is an application concern, and the ledger does not enforce
one.

With `DEBIT_MUST_NOT_EXCEED_CREDIT` the account's debits must not exceed its
credits. Its balance must not go negative, and it must not take a debit leg.
Validation rejects a debit leg on such an account. It is also the only kind of
account resolve selects postings for.

`CREDIT_MUST_NOT_EXCEED_DEBIT` is the mirror, and it bounds the balance alone. A
credit leg is what every credit creates, so an account that could hold none
could never receive value. That asymmetry is why `create_account` refuses both
flags at once: the pair would leave an account unable to hold a posting of
either side (ADR-0027).

`BALANCE_MUST_NET_TO_ZERO` is the clearing rule, and it bounds the balance at
exactly zero. It bounds no posting either, so value passes through such an
account inside one transfer. A credit in and a debit out net to zero.
An entry that would leave value behind is refused as `NotCleared`. It is refused
beside either bound, as redundant rather than contradictory (ADR-0033).

Use `Account::debit_must_not_exceed_credit(id)` and
`Account::credit_must_not_exceed_debit(id)` to set a flag, and
`Account::forbids_overdraft()` and `Account::forbids_surplus()` to query one.

## The Debit-Must-Not-Exceed-Credit Constraint Under Concurrency

An account that forbids overdraft has a balance floor at zero, and the UTXO
model alone does not back that floor. Two concurrent transfers could each pass a
snapshot validation and together push the balance negative, which is write-skew.

Under the atomic-commit model (ADR-0015) the transaction re-runs the floor check
and the freeze and close checks **inside itself**. It runs them after the delete
of the consumed postings and the insert of the created ones, so they see the
true post-commit state. A projected negative balance on an account that forbids
overdraft aborts the whole transaction.

On PostgreSQL the transaction takes the involved account-head rows `FOR UPDATE`
before the live-posting writes. That serializes concurrent commits which touch
the same account. On SQLite the single write transaction serializes the writers.
So the floor is **strict** and not best-effort.

Double-spend safety comes from the same transaction. The delete of a consumed
live row is the atomic single-winner claim, so two commits cannot both spend it.
This supersedes the best-effort tradeoff that
the dumb-storage saga recovery
records. See
[doc/adr/0015-atomic-storage-commit.md](adr/0015-atomic-storage-commit.md).

An account that permits overdraft has no floor to violate.

## What a Read Guarantees

Every read is account scoped (ADR-0023), and none of them takes a transaction. So a read beside a concurrent commit is eventually consistent, and this section states what that means rather than leaving it to be inferred.

| Read | What it is | What a concurrent commit can do to it |
|---|---|---|
| `balance_exact` | One exact `SUM()` over the live rows of one `(account, asset)` | Nothing. The sum is one statement, so it sees the state before the commit or the state after it |
| `balance`, `balance_as_of`, `turnover` | A cache-point read plus a folded tail, which is two statements | A commit between them is visible to the second and not the first. The answer is still a state the ledger held, and it may be older than the newest one |
| `balances`, `holdings`, `list_subaccounts` | Several reads, one per subaccount or asset | Each is its own instant, so the set can mix instants. Two entries need not be from one moment |
| `postings`, `history`, `query_transfers`, `query_postings` | Paged reads ordered by a key | A commit during the paging can add a row the walk has passed, or move one into a page already read |

The guarantee each read does give is that it answers from committed state. A commit is one store transaction (ADR-0015), so no read observes half of one: a posting is live or spent, never both, and a transfer is recorded with every posting it created or with none.

The invariant the module holds is that `balance` equals `balance_exact` once no commit is in flight. A cache point shortens the tail and never decides the answer, so correctness never depends on one (ADR-0013).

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

The resolve step aggregates the net debit per (account, asset) pair across all the movements. Then, for each pair with a positive net debit, it reads the balance constraint of the account and takes one of two paths.

An account that permits overdraft proves nothing by a selection, so
`resolve_envelope` creates one **debit leg** for the whole net debit and
consumes nothing. It reads no postings at all. A deposit therefore costs one
account row and no live set (ADR-0026).

An account that forbids overdraft must prove it holds what it owes, so
`resolve_envelope` runs a **greedy largest-first** selection:

1. Filter to the live credit postings of the target asset.
2. Sort by value, highest first.
3. Add values until the sum meets or passes the target.

If the selected sum passes the target, the resolve step creates a **change
posting** that returns the remainder to the sender. This is exactly like a
change output in Bitcoin. If the credit postings do not cover the debit, the
transfer fails with `InsufficientFunds`. An account absent from the loaded set
counts as one that forbids overdraft, so an under-fetch refuses the transfer
and never creates value.

Aggregation before selection means that several movements which debit the same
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
See [ADR-0017](adr/0017-one-live-set-no-reservations.md).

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

Two routes run it. A caller runs the method. The background task that a balance read already spawns for the cache point also folds, when the live set is at `compaction_threshold`. Both are best effort. A concurrent spend of a posting the fold chose makes the double-spend guard reject the entry. Nothing is applied, and the next run folds what is left. See [ADR-0024](adr/0024-compaction-of-an-accounts-live-postings.md).

The fold does not run inside `resolve`. A fold of a credit against an account's offsets on every transfer would make two concurrent transfers consume the same rows. One of them would then be rejected on an account that every one of them touches. The mint instead of a selection (ADR-0026) exists for the same reason.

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
[ADR-0034](adr/0034-a-report-of-independent-commits.md).

### Reversal

`reverse()` creates a compensating transfer. It consumes the postings that the
original created and recreates the postings that the original consumed. So it
undoes the operation and keeps the full audit trail.
