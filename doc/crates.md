# Crate Reference

## kuatia-core

Pure, sans-IO (Input/Output) decision logic. No async runtime, near-zero
dependencies (`sha2`, `serde`, `bitflags`).

### Modules

| Module | Purpose |
|--------|---------|
| `types` | Domain model: all core types, binary serialization, and `AutoId` generator |
| `validate` | `validate_and_plan()`: single entry point for invariant enforcement |
| `totals` | `account_deltas()` and `gross_totals()`: what an envelope moves, per account and as a gross debit and credit per asset. The two sides of an envelope are not the two sides of the book, so this is what reports a deposit as 500 against 500 |
| `hash` | Double-SHA-256 (Secure Hash Algorithm), canonical encoding helpers, transfer/account hashing |
| `verify` | `check_conservation()` and `check_id()` over a `RecordFault`: the pure checks the audit walk applies to one stored record (ADR-0031) |
| `posting_resolution` | Turns movements into postings. It covers each net from the legs the account holds, largest first, and the store answers that prefix rather than the whole set (ADR-0037) |

### Key Types

| Type | Description |
|------|-------------|
| `AccountId { id: i64, sub: i64 }` | Stable account identity: a base id plus a subaccount (`sub = 0` is the main account). A public function takes `impl Into<AccountId>`, or `impl TryInto<AccountId>` where a code string can reach it |
| `AssetId(u32)` | Asset identifier (USD, BTC, etc.). Conservation boundary |
| `TransferId([u8; 32])` | Content-addressed double-SHA-256 of transfer bytes |
| `PostingId { transfer, index }` | Identifies a posting by its creating transfer + position |
| `AccountSnapshotId { account, snapshot_id }` | Account state hash for version pinning |
| `internals` | The seam the other crates reach the money representation through: `cent`, `amount`, `scale`, and the `kuatia-money` re-exports. Not public API (ADR-0018) |
| `OverflowError` | Returned when a monetary operation would overflow or underflow |
| `PostingState` | Derived posting state (from live-index membership, not stored): `Live`, `Spent`, `Missing` |
| `PostingFilter` | Read filter over derived posting state: `Live`, `All` |
| `Scale` | Decimal places, for parsing and formatting a decimal string. Not stored and not public; an amount formats itself |
| `Asset` | Registry row: `{ id, code, symbol, decimals }`. Written once, never updated (ADR-0017) |
| `Amount` | A non-negative magnitude, a `Direction`, and the `Arc<Asset>` it is denominated in. The only money type on the public surface. Built by conversion, value first: `(500, usd)` is minor units, `("5.00", usd)` the written form, and each also takes `&usd`. A negative value is refused, so the signed integer tuples are `TryFrom`. `into_debit(self)`, `into_credit(self)`, `into_direction(self, d)` and `reversed(self)` state a side (ADR-0035). Gives up `Display` at the asset's scale, checked arithmetic that refuses two assets, and `minor_units() -> i128`, which is the magnitude. `checked_add` and `checked_sub` take two amounts of one side and refuse a mismatch, and `checked_net` is the one operation that crosses sides |
| `Denominate` | `usd.amount("100.00")?` on an `Asset` or an `Arc<Asset>`: the same conversions from the asset's side. A trait, so it must be in scope; the prelude brings it. See [transfers.md](transfers.md#the-verb) |
| `AmountError` | `AssetMismatch`, `Overflow`, `Parse` or `NegativeMagnitude`: why an amount could not be built or combined |
| `TransferError` | `Amount` or `AccountCode`: which argument of a builder verb could not be converted |
| `Posting` | Immutable quantity of one asset owned by one account. The `amount` carries the direction, so `direction()` reads it from there and nothing applies or splits a sign. Carries no state field; its state is derived from live-index membership (see `PostingState`) |
| `Direction` | `Debit` or `Credit`. Which way an amount points. Equal sides add their magnitudes and opposite sides subtract them, so a balance is itself directed. `flip` gives the opposite. It names a leg or a balance, and never an account's normal side |
| `NewPosting` | Posting to be created (no id yet, assigned during validation) |
| `Transfer` | Atomic unit: consumes postings + creates postings + metadata |
| `EnvelopeBuilder` | Fluent builder for `Envelope` construction (the resolved form; `TransferBuilder` builds the intent) |
| `REFERENCE_KEY` | Reserved metadata key for a caller's transfer reference, set via `TransferBuilder::reference` |
| `Envelope::reference()` | The caller's reference bytes from the reserved key, or `None`. Bytes, not a string: a caller writing the metadata map directly is not held to UTF-8 |
| `ValueDate` | The day an entry takes effect, as days since 1970-01-01. A calendar day rather than an instant, so no timezone shifts it. `ValueDate::new(y, m, d)` rejects a date that does not exist |
| `Account` | Versioned entity with flags, book, metadata. `Account::new(id)` is unbounded in both directions. `debit_must_not_exceed_credit(id)` forbids a created debit leg, so the balance cannot fall below zero, and `credit_must_not_exceed_debit(id)` forbids a created credit leg, so it cannot rise above zero. `credit_normal(id)` declares the normal side and bounds nothing. `forbids_overdraft()`, `forbids_surplus()` and `is_credit_normal()` query them |
| `AccountFlags` | Bitflags. `FROZEN`, `CLOSED` and `INFLIGHT` are the lifecycle flags. `DEBIT_MUST_NOT_EXCEED_CREDIT` forbids a created debit leg, so the balance stays `>= 0`. `CREDIT_MUST_NOT_EXCEED_DEBIT` forbids a created credit leg, so it stays `<= 0`. `CREDIT_NORMAL` declares the normal side and enforces nothing. The floor with the ceiling is refused at `create_account`, because the pair forbids both legs |
| `Metadata` | `BTreeMap<String, Vec<u8>>` for free-form key-value data |
| `Receipt` | Confirmation of a committed transfer (contains `transfer_id`) |
| `AutoId` | Snowflake-inspired i64 ID generator: `[0][40-bit ms][23-bit CRC32 or counter]`. The ms field counts from `KUATIA_EPOCH_MS` (2026-01-01T00:00:00Z), which is about 34.8 years forward. Lives in `kuatia-types::autoid` |

### Validation Invariants

`validate_and_plan(input: PlanInput) -> Result<Plan, ValidationError>` checks,
in order:

```mermaid
graph TD
    A[1. Non-empty] --> B[2. No duplicate consumes]
    B --> C[3. Posting existence]
    C --> E[4. Account existence & lifecycle]
    E --> F[5. Snapshot pinning]
    F --> BP[6. Book policy]
    BP --> G[7. Per-asset conservation]
    G --> H[8. The direction of a created leg]
    H --> I[Plan]
    style I fill:#e8f5e9
```

1. **Non-empty**: transfer must consume or create at least one posting
2. **No duplicate consumes**: each posting consumed at most once
3. **Posting existence**: every consumed posting exists in the immutable table.
   A `Posting` carries no state, so the commit transaction's own delete gives
   double-spend safety, and this step does not
4. **Account existence & lifecycle**: all referenced accounts exist, not frozen,
   not closed
5. **Snapshot pinning**: account snapshots (if provided) must match current
   state
6. **Book policy**: when a book is loaded, referenced assets/accounts/flags must
   be allowed by the book
7. **Per-asset conservation**: `sum(consumed) == sum(created)` for each asset
8. **The direction of a created leg**: a created
   leg lands only on an account that may create that side. An account that
   forbids overdraft creates no debit leg, and one that forbids a surplus
   creates no credit leg. That pair of rules is the whole of both balance
   bounds, and neither reads a balance (ADR-0034).

The output is a `Plan`. It holds `transfer_id`, `postings_to_deactivate` and
`postings_to_create`.

---

## kuatia

The async resource layer, and the only crate that an application depends on. It
re-exports `kuatia-core`, `kuatia-types` and `kuatia-storage`. So a caller
reaches the crates below it, and names none of them in a manifest.

### Features

| Feature | Effect |
|---------|--------|
| `sqlite` | Re-exports the SQL backend as `kuatia::sql` with the SQLite driver, and enables `Ledger::connect` |
| `postgres` | The same, with the PostgreSQL driver |
| `i128` | Swaps the `Cent` backing to `i128` across the whole chain |

Both backend features are off by default, so an application on `InMemoryStore`
or a hand-written `Store` does not compile `sqlx`.

### Modules

| Module | Purpose |
|--------|---------|
| `kuatia` | `Ledger`: primary API (non-generic, uses `Arc<dyn Store>`), atomic commit engine, intent layer |
| `store` | `Store` composite trait + sub-traits (`AccountStore`, `PostingStore`, `TransferStore`, `CommitStore`, `EventStore`, `AssetStore`, `BookStore`, `BalanceProjectionStore`) |
| `error` | `StoreError`, `LedgerError`: unified error hierarchy |
| `mem_store` | `InMemoryStore`: in-memory `Store` implementation for tests |
| `sql` | The SQL backend (`SqlStore`), under the `sqlite` or `postgres` feature |
| `prelude` | The domain types, the builders, `Ledger`, the stores, and the query and paging types (`TransferQuery`, `PostingQuery`, `Page`, `TransferRecord`, `LedgerEvent`) in one import |
| `workflow` | `run_transfers`: multi-transfer LIFO composition over `commit`/`reverse` |
| `ledger::verify` | `Ledger::verify`, `VerifyReport`, `Finding`: the audit walk over the whole store |

### Open a ledger

```rust
let ledger = Ledger::new(InMemoryStore::new());
let ledger = Ledger::connect("sqlite://ledger.db?mode=rwc").await?;
let ledger = Ledger::connect("postgres://user:pass@host/db").await?;
```

`Ledger::connect` installs the driver, connects a one-connection pool and
applies the schema. To size the pool yourself, build a `SqlStore` from your own
pool and pass it to `Ledger::new`. `SqlStore::connect` documents the two traps
that you then take on.

### Ledger API

#### Commit (atomic)

`commit(transfer)` resolves the intent into an envelope (read-only), validates
it in the pure core, then applies the effects through
`store.commit_envelope(..)` in one transaction. The store re-checks the stateful
guards inside it:

```mermaid
graph LR
    A[resolve] -->|Envelope| V[load + validate_and_plan]
    V --> C["store.commit_envelope(..)"]
    C -->|"one tx: idempotency + double-spend + freeze/close + floor, then apply"| E[Receipt]
    style E fill:#e8f5e9
```

A crash leaves no half-applied state, so there is no recovery step.

`commit_all(transfers)` takes the same route through `store.commit_batch(..)`,
which runs that per-envelope sequence once per transfer inside one transaction.
`commit_each(transfers)` is a loop over `commit`, so it is one transaction per
transfer and adds no sequence of its own.

#### Convenience

| Method | Description |
|--------|-------------|
| `commit(transfer)` | Resolve intent, validate, then one atomic store commit |
| `commit_envelope(envelope)` | The envelope commit path: validate → atomic `store.commit_envelope`; for pre-built/FX envelopes |
| `commit_all(transfers)` | Several transfers as one atomic unit, applied in order over `store.commit_batch`, so a leg can spend what an earlier leg delivered. One refusal discards the batch, as `LedgerError::BatchRejected`. Capped at `MAX_BATCH_TRANSFERS` (ADR-0024) |
| `commit_each(transfers)` | Each transfer on its own, with one `Result` per input in input order. A refusal costs that transfer alone. No outer `Result` and no cap, because no failure is global and each transfer is its own transaction (ADR-0027) |
| `reverse(transfer_id)` | Builds a compensating envelope and runs `commit_envelope` |
| `verify()` | Walks the store and reports what it cannot reconcile: conservation, the recomputed id, live-index agreement, cache-point agreement and the account chains. Repairs nothing. Administrative, so its cost grows with the ledger (ADR-0031) |
| `compact(account, asset)` | Folds the live postings of one `(account, asset)` into one posting of their net sum, through the same commit path. `None` when there are fewer than two to fold. Moves no money (ADR-0021) |

#### Intent Layer

`TransferBuilder` builds a transfer, and `ledger.commit(transfer)` commits it:

| Builder method | Description |
|---------------|-------------|
| `.transfer(debit, credit, amount)` | The only verb. One movement: value leaves `debit` and arrives at `credit`. Each endpoint is anything that names an account, and `amount` is anything convertible into a positive [`Amount`](glossary.md#amount) |
| `.reference(text)` | The caller's own reference, which makes a repeatable transfer its own transfer |
| `.book(id)` | The book that gates the transfer |
| `.value_date(day)` | The day the entry takes effect, when that differs from the day it commits |
| `.metadata(map)` | Replaces the whole metadata map, the reference included |
| `.build()` | `Result<Transfer, TransferError>`: the first argument that failed to convert, or the transfer |

`ledger.transfer(debit, credit, amount, reference)` commits a single-movement
transfer with no builder. The reference is mandatory there (ADR-0022).

#### Account Lifecycle

| Method | Description |
|--------|-------------|
| `create_account(account)` | Create account and emit AccountCreated event |
| `freeze(id)` | Set FROZEN flag, increment version, emit AccountFrozen event |
| `unfreeze(id)` | Clear FROZEN flag, increment version, emit AccountUnfrozen event |
| `close(id)` | Set CLOSED flag (needs zero active postings), emit AccountClosed event |
| `set_metadata(id, map)` | Replace `metadata` as a new version, emit AccountMetadataChanged event. The whole map, not a merge. A frozen account accepts it, a closed one and a hold refuse it (ADR-0028) |

#### Queries

| Method | Description |
|--------|-------------|
| `asset(code, symbol, decimals)` | The asset with this code, registered on first sight. Returns the handle; a code registered at another precision is refused (ADR-0019) |
| `asset_by_id(id)` | The registered asset with this id, cached for the life of the process |
| `balance(account, asset)` | The everyday read: closest cache point plus the folded tail since its watermark. Returns an `Amount`, hydrated from the registry. `asset` is anything that names one: the handle, the row, or the id |
| `balance_as_of(account, asset, as_of)` | The balance at a past commit instant (unix ms), bounded above by `as_of`; commit time, never the value date |
| `balance_exact(account, asset)` | The authoritative sum of the live (unspent) postings, uncached. What the commit path reads |
| `balance_in_normal_side(account, asset)` | The balance stated on the side the account is normally on. A credit-normal account as it stands, a debit-normal one negated. A negative figure here is a contra balance |
| `turnover(account, asset)` | The gross debit and credit of one account over its whole history, as `Totals`. Both magnitudes, both monotonic. Counts the legs that face a counterparty, so change and compaction count as nothing |
| `holdings(account)` | One entry per asset the account holds, through the cached read |
| `balances(account, asset, sub?)` | One entry per non-closed subaccount; never summed across them (ADR-0007) |
| `list_accounts()` | All current account snapshots |
| `get_accounts(ids)` | Latest snapshot of each account, in input order |
| `query_transfers(query)` | Paginated, filtered transfer history (by date range, book) |
| `history(account)` | All transfers involving an account |
| `postings(account)` | All postings (any state) |
| `get_postings(ids)` | Postings by id from the immutable record; a consumed posting still resolves, which is how a reader recovers the debit side of a committed envelope |
| `query_postings(query)` | Paginated, filtered postings (by asset, `PostingFilter`) |
| `account_history(id)` | All version snapshots |
| `get_events_since(seq, limit)` | Query ledger event log after a sequence number |

### Store Trait

The `Store` trait is a composite of focused sub-traits. A transfer commits
atomically through `CommitStore`. The other posting and account write methods
are simple instructions that return the number of affected rows, as a `u64`. A
read and a setup step use them.

```mermaid
graph TB
    Store --> AccountStore
    Store --> PostingStore
    Store --> TransferStore
    Store --> CommitStore
    Store --> EventStore
    Store --> AssetStore
    Store --> BookStore
```

- **`AccountStore`**: `get_accounts`, `create_account`,
  `get_account_history`, `list_accounts`; a version is appended only by
  `CommitStore::commit_transition`
- **`PostingStore`**: `get_postings`, `get_posting_states`,
  `get_postings_by_account(account, sub?, scope, state)`, where a
  `PostingScope` is every asset, one asset, or a cover. A cover is one `Amount`:
  its direction is the side selection may consume, its magnitude is the net it
  owes, and it carries the asset (ADR-0037). The answer is the covering prefix of
  that side in magnitude order (ADR-0037),
  `query_postings(query)`, `live_balances(keys) -> Vec<Amount>`,
  `live_posting_count(account, asset) -> u64`. The balance is the money read a
  backend can compute itself, because it can do so exactly (ADR-0013). It groups
  by `(account, asset)`, so it folds nothing across accounts. The
  count counts rows, which is what compaction asks before it reads a live set. These are all reads, because only `CommitStore` writes a posting
- **`TransferStore`**: `get_transfer`, `get_transfers_for_account`,
  `query_transfers`
- **`CommitStore`**: `begin() -> LedgerTx`: the atomic write boundary
  (ADR-0012). `commit_envelope(request) -> CommitOutcome`,
  `commit_batch(requests) -> BatchOutcome` and
  `commit_transition(next, event) -> TransitionOutcome` are provided over it,
  so a backend implements `begin` and the steps of `LedgerTx` and inherits the
  sequence (ADR-0023). A backend that can apply a whole transfer its own way
  can override any of them. `commit_envelope` runs `tx::apply_envelope` once
  and `commit_batch` runs it once per request in one transaction, so both reach
  the same per-envelope sequence
- **`EventStore`**: `append_event` (idempotent on a dedup key: a transfer's id,
  or a lifecycle transition's `(account, version)`), `get_events_since`
- **`AssetStore`**: `create_asset`, `get_assets`, `get_asset_by_code`,
  `list_assets`
- **`BookStore`**: `create_book`, `get_book`, `list_books`
- **`BalanceProjectionStore`**: `append_balance_projection`,
  `get_closest_balance_projections(keys, as_of)`

Every read on these traits takes a set and never one key (ADR-0036). It answers
in input order, one row per id asked for, and an absent id fails the whole read
naming that id. The two reads where absence is ordinary return a hole in its own
slot instead: a key with no live posting reads as zero, and a key with no cache
point reads as `None`. A caller that wants one key asks through `Ledger`, which
keeps `get_account` and `asset_by_id`, so the singular is where a caller asks
about one thing and never where a loop would cost a round trip.

A commit is a sequence of steps inside **one** transaction, and not a sequence
of writes that each commit on their own. So crash-safety comes from the
transaction rather than from write-ahead recovery. It is also the only way the
ledger ever writes a posting.

`LedgerTx` is that transaction, as the steps the sequence needs. It reads a
transfer receipt, locks a set of account heads, spends live postings and creates
postings. It sums a set of live balances, records a transfer, appends an account
version, appends an event, and commits. A step is set-oriented wherever the
sequence knows the whole set up front. A backend then answers in one round trip,
and not one per row. Nothing on it decides anything, and dropping it rolls the
transaction back, which is how a refused commit leaves nothing behind.
`apply_envelope` and `apply_transition` hold the order, once, for every
backend.

#### Derived posting state

A posting's state is its live-index membership:

- In the live index, the posting is `Live`.
- In the immutable table alone, it is `Spent`.
- In neither table, it is `Missing`.

The posting row itself never changes, and only a commit moves one between the
two tables.

```mermaid
stateDiagram-v2
    [*] --> Live: commit creates it
    Live --> Spent: commit consumes it
```

The delete of the consumed live row inside the commit transaction is the atomic
single-winner claim. So two commits cannot both spend a posting. The commit
whose delete affects no row is refused with `CommitRejection::DoubleSpend`. See
[ADR-0014](adr/0014-one-live-set-no-reservations.md).

Balance computation lives in the Ledger and not in the Store. `balance_exact`
asks the store for one exact aggregate, which is `PostingStore::live_balances`
(ADR-0013). `balance` folds a tail on top of a cache point.

Cache maintenance sits apart, on `ledger.projection()`, and `ProjectionConfig`
tunes it. Neither one affects what a balance says. They affect only the speed of
the read (ADR-0011). `ProjectionConfig` also carries the compaction threshold
and limit. The background task a read spawns for the cache point is what folds
a fragmented live set (ADR-0021).

### Error Hierarchy

```
LedgerError
├── Validation(ValidationError)   // from kuatia-core (includes Overflow)
├── Store(StoreError)             // storage failures
├── Selection(SelectionError)     // insufficient funds (includes Overflow)
├── TransferNotFound
├── PostingNotReversible
├── DoubleSpend                  // a consumed posting was not live at commit time
├── AccountNotFound
├── AccountNotEmpty              // can't close with active postings
├── AccountAlreadyClosed
├── BookNotFound                 // transfer named a book that does not exist
├── Overflow                     // monetary arithmetic overflow
└── CompensationFailed           // multi-transfer reversal failed (original + compensation errors)
```

```
StoreError
├── NotFound(String)
├── Internal(String)
└── Misconfigured(String)   // backend setup missing, retrying will not fix it
```

`StoreError` carries IO only, as `NotFound` and `Internal`. The atomic
`commit_envelope` reports a domain refusal as an
`Ok(CommitOutcome::Rejected(CommitRejection))` value. The refusal is a
double-spend, a frozen account, a closed account or an overdraft. The ledger
maps that value to a `LedgerError`.

The other writes return a count, and those are `create_account` and
`create_book`. The caller reads what the count says.

Both trees above are abridged, and both enums are `#[non_exhaustive]`
(ADR-0029). So a `match` on one needs a wildcard arm, and a new rejection in a
later release reaches that arm rather than breaking the build.
`PostingError`, `AmountError`, `InvalidDate` and `ParseDecimalError` carry the
attribute for the same reason. `BatchOverlayError`, `ResolveError` and
`TransferError` do not, because a caller matches the `LedgerError` they convert
into. The store outcome enums (`CommitOutcome`, `BatchOutcome`,
`CommitRejection`, `TransitionOutcome`, `TransitionRejection`) do not either:
they are a closed protocol between the ledger and its store, and the ledger
must handle every rejection its store can produce.

### Multi-Transfer Composition

`workflow::run_transfers(ledger, transfers)` commits the transfers in order. On
the first failure it reverses the receipts it already committed, in
last-in-first-out order, through `ledger.reverse(..)`. Each single commit is
already atomic in the store, so this is a plain runner and not a saga machine.

```rust
use kuatia::workflow::run_transfers;

let receipts = run_transfers(&ledger, &[
    TransferBuilder::new().transfer(bank, alice, ("50.00", &usd)).build()?,
    TransferBuilder::new().transfer(alice, bob, ("20.00", &usd)).build()?,
])
.await?;
```

If a transfer fails, the runner reverses the committed ones and returns the
original error. A reversal that fails surfaces as
`LedgerError::CompensationFailed`.
