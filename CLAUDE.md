# Kuatia: Project Context

## What is this

Kuatia is an append-only, auditable, multi-asset UTXO-style ledger library in Rust. Value is tracked as postings, each on one side of the book, and there is no mutable balance field. A transfer consumes and creates postings in one step, and it enforces per-asset conservation. That is the double-entry-style safety invariant: `sum(consumed) == sum(created)` per asset.

## Crate layout

```
crates/
  kuatia-money/     Cent monetary type + CentBacking trait; integer width (i64 default, i128 via feature) is hidden and swappable
  kuatia-types/     Domain types: AccountId, Posting, Movement, AutoId, etc.; re-exports Cent/Scale from kuatia-money
  kuatia-core/      Pure, sync, no-IO logic: validation, hashing, posting selection
  kuatia-storage/   Store trait (8 sub-traits), InMemoryStore, conformance tests
  kuatia-storage-sql/  SQL backend: SQLite/PostgreSQL via sqlx
  kuatia/           Async layer: Ledger resource, atomic commit engine, intent API
doc/
  architecture.md   Architecture decisions and rationale
  crates.md         Crate reference: modules, types, APIs
  accounts.md       Account model, balance constraint, lifecycle
  transfers.md      Transfer/Movement API, resolve algorithm
  journaling.md     Journaling: transfers as (compound) journal entries
  glossary.md       Terms, book design, exchange & supermarket examples
  accounting-mapping.md  Classical double-entry ↔ Kuatia term mapping
```

## Key concepts

- **Asset / Amount**: an `Asset` is a registry row (`{ id, code, symbol, decimals }`), written once and never updated, and `decimals` is the scale its written amounts parse at. A caller names one by code. `ledger.asset("EUR", "\u{20ac}", 2)` registers it on first sight and returns the handle. The id is minted in Rust like an account's, `code` is unique, and a code registered at another precision is refused (ADR-0019). `asset_by_id` is the lookup. An `Amount` is a value plus the `Arc<Asset>` it is denominated in, and only a conversion builds one. The value comes first: `(500, usd)` for minor units, and `("5.00", usd)` for the written form. `(500, &usd)` borrows the handle, and `usd.amount(..)` works from the asset's side through the `Denominate` trait. Everything above the database columns holds one: `Movement`, `Posting`, `NewPosting`, `BalanceProjection`. An amount serializes with its asset, so a stored record decodes with no registry. The content address still hashes the asset id and the value, and a golden vector in `kuatia-core` freezes that. `Cent` is in no public signature, and the other crates reach it through `kuatia_types::internals`; a caller uses `Display`, the checked arithmetic, or `minor_units() -> i128`. `AssetId` stays public as an asset's name. An unregistered asset has no amount: commits and balance reads of one fail (ADR-0017, ADR-0018).
- **Amount / Direction**: an `Amount` is a non-negative magnitude plus a `Direction`, which is `Debit` or `Credit`, and both are fields (ADR-0035). A debit and a credit are opposite, so equal sides add their magnitudes and opposite sides subtract them. `checked_add` and `checked_sub` take two amounts of one side and refuse a mismatch with `AmountError::DirectionMismatch`, and `checked_net` is the one operation that crosses sides: a debit of 500 netted against a credit of 300 comes to a debit of 200, and the larger operand keeps its own side. `checked_net_sum` is the fold of it. A zero magnitude stands on no side, so it combines with either, which is what lets the credit zero of `Amount::zero` seed a fold of debits. A balance is therefore itself a directed amount and needs no second type. A bare quantity is a credit, so `(500, usd)` and `("5.00", usd)` are five dollars arriving. A negative value is not an amount at all: every public conversion refuses one, so the signed integer tuples are `TryFrom` and answer `AmountError::NegativeMagnitude`. `into_debit(self)`, `into_credit(self)` and `into_direction(self, d)` are how a side is stated, and `reversed(self)` is the flip a reversal takes. All four consume, because the direction is a field and not a view of one. `minor_units()` is the magnitude and never negative, `direction()` says which way, and `Display` names the direction (`250.00 USD Dr`). A zero magnitude is always a credit, which is what keeps equality a field compare and a sum associative under it. The arithmetic reads no sign: `cent()` and `from_signed` serve the hash preimage and the grouped SQL sum alone, so the preimage writes the same bytes. There is no negation on the public surface, no `flipped` and no `with_direction`.
- **Posting**: a quantity of one asset owned by one account. `Posting { id, owner, amount }`, and `direction()` reads the direction off the amount, so a leg states it one time. `Posting::new` is infallible, because a directed amount cannot hold a negative magnitude. There is no `Side`, no `signed()` and no `from_signed`. State is live-index membership, so a posting is Live (unspent) or Spent, with nothing in between.
- **Movement**: the fundamental unit of intent, an `Amount` moving from one account to another. There is one verb: a caller writes `.transfer(debit, credit, ("5.00", usd))`, or `ledger.transfer(debit, credit, ("5.00", usd), reference)` for a single-movement transfer with no builder (ADR-0022). A payment, a deposit and a withdrawal are the same call, and the balance constraint of the debit account is what tells them apart. The amount is always positive, because the side a posting lands on carries the direction. The stored `Movement { from, to, amount }` keeps the id and the value apart. The postings it resolves into carry an `AssetId`, and a `Movement` must stay deserializable while an `Amount` cannot be.
- **Envelope**: concrete postings to consume and create, which is the resolved form of movements.
- **Conservation**: for each asset, `sum(consumed) == sum(created)`, settled in two steps by `kuatia_core::conservation::check`, which the commit path and the audit walk both call. Step 1 cancels the created legs that offset each other, so a funding entry's minted pair is gone before anything is summed. Step 2 sums both sides and compares them as amounts, which carries the asset and the direction into the comparison instead of discarding both for a bare integer. A cancelled pair moves no net, so the verdict is unchanged; what it buys is that a break names the side of each figure, and that the per-asset bucket stays a second line of defence rather than the only one. Breaks come back in asset-id order. The two sides of an envelope are not the two sides of the book. A consumed posting is a deleted credit leg, and a change posting is a credit leg with no business counterpart. So this check does not read as a trial balance, and a deposit satisfies it as zero against zero. Each bucket nets a debit against a credit *within its own side of the envelope*, so the two are not a debit total and a credit total. The gross pair comes from the per-account delta instead (`kuatia_core::totals`), which reports that deposit as 500 against 500.
- **Normal side**: the ledger records none (ADR-0040). The side an account normally stands on is part of an accounting class, and an account carries no class. A balance already names the side it stands on, so a report that states a figure the other way calls `Amount::reversed` and holds the class itself, in metadata or in its own table. `AccountFlags::CREDIT_NORMAL`, `Account::credit_normal`, `Account::is_credit_normal` and `Ledger::balance_in_normal_side` are all removed, and bit 5 is `RESERVED_5`. Do not reintroduce them. Neither TigerBeetle nor Formance records a normal side either.
- **Turnover**: `ledger.turnover(account, asset)` returns the gross debit and credit of one account over its whole history, as `kuatia_core::Totals` (ADR-0026). A balance says where an account stands and a turnover says how much passed through it. Both totals are magnitudes and neither ever falls. The pair counts the legs that face a counterparty, and each total points the way its own name says, so their sum is the balance. Those legs are a created credit leg with a `payer` that is not its own owner, and a consumed debit leg less the part returned as change. The debit side comes from the balance. Change names its own owner as its payer, which is what tells it from a leg the account issued. So change counts on neither side, a compaction counts as nothing, and value routed through an account counts on both. A cache point stores the pair beside the balance.
- **Balance constraint**: two per-account flags, and each names the leg an entry may not create on the account (ADR-0034). `AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT` forbids a created debit leg, so every live posting the account owns is a credit leg and their sum cannot fall below zero. The account pays by consuming those legs and taking back the change. `AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT` is the exact mirror: it forbids a created credit leg, so the account owns debit legs only and its balance cannot rise above zero. It absorbs a credit by consuming a debit leg it issued, which is how a withdrawal reaches the boundary of the ledger. An earlier record said that was impossible, and ADR-0034 reverses it. Default (no flag): unbounded in both directions, and it mints a debit leg for whatever its own credit legs do not cover. Both flags at once are refused by `create_account`, as `LedgerError::ConflictingBalanceConstraints`, because the pair forbids both legs and leaves an account that can create none. The bound follows from the legs the account can own, so no balance read enforces it: neither validation nor the commit transaction reads one. Construct with `Account::debit_must_not_exceed_credit(id)` and `Account::credit_must_not_exceed_debit(id)`; query with `forbids_overdraft()` and `forbids_surplus()`. There is no bounded floor, no bounded ceiling, no clearing rule (removed in ADR-0034) and no system/external policy label.
- **Atomic storage commit**: the `Store` applies a whole transfer in one transaction via `CommitStore::commit_envelope` (and a whole account-version transition via `commit_transition`). The pure core validates first. The transaction re-checks the stateful guards inside it, which are double-spend and freeze/close, so they are strict and not best-effort. It reads no balance, because both balance bounds hold from the content of the envelope (ADR-0034). `commit(transfer)` = resolve (read-only) then `commit_envelope`; `reverse()` builds a reversal envelope and runs the same path. A crash leaves no half-applied state, so there is no write-ahead log and no recovery. See [doc/adr/0012-atomic-storage-commit.md](doc/adr/0012-atomic-storage-commit.md). `commit_envelope` and `commit_batch` are the only ways a posting is ever written, and both run the same per-envelope sequence over `tx::apply_envelope`. `commit_transition` is the only way a version is ever appended, so no caller can skip the guards (ADR-0014). Everything else on `Store` reads, apart from `create_account`, `create_asset`, `create_book`, `append_event` and `append_balance_projection`.

## Architecture

- **Pure core / async layer separation**: kuatia-core has zero IO, fully deterministic, testable with golden vectors. kuatia adds the async Store trait and the commit engine.
- **Atomic commit path**: `commit(transfer)` = resolve (read-only) → validate in the pure core → `store.commit_envelope(..)`. That one transaction spends the consumed postings, inserts the created ones, stores the transfer, and appends the committed event. `reverse()` builds a reversal envelope and runs the same path. `commit_all(transfers)` applies several transfers in one transaction over `store.commit_batch(..)`, which runs that same per-envelope sequence once per transfer (ADR-0024). So there is one envelope sequence, reached through two store methods.
- **In-transaction guards**: the store checks the state an envelope cannot carry, and nothing else. Double-spend comes first, and the delete-affected-count is the atomic single-winner claim, which is the whole proof that an account held what the entry spends. Freeze/close covers the involved accounts. It reads no balance: a bound follows from the legs the account can own, which the pure core settles from the envelope alone (ADR-0034). A domain rejection is a typed `CommitRejection` the ledger maps back to a `LedgerError`.
- **No recovery**: because a commit is all-or-nothing, a crash leaves no half-applied state. There is no `PendingSaga`, no `SagaStore`, and no `Ledger::recover()`. Multi-transfer composition is a plain LIFO runner (`workflow::run_transfers`) over `commit`/`reverse`, not a saga VM.
- **Content-addressed transfers**: TransferId = double-SHA-256 of canonical bytes. Provides idempotency and tamper evidence.
- **Append-only accounts**: versioned, never modified in place. Snapshot pinning (validate-time) prevents TOCTOU races. The freeze/close guards are re-checked strictly inside the atomic commit transaction (ADR-0012). A balance bound needs no such re-check, because it depends on no state (ADR-0034).
- **Store uses `Arc<dyn Store>`**: Ledger is non-generic.

## Resolve algorithm

Two-pass:
1. For each movement, draft a credit leg on `to`, and accumulate the net debit on `from` and the net credit on `to`.
2. Cover each net from the legs the account already holds. A bound names the leg an account may not create, and selection is how it settles a net it cannot create that leg for (ADR-0034). So an account that forbids a surplus settles a debit by taking a debit leg and reads nothing, and every other account settles a credit by taking a credit leg and reads nothing. The other two cases filter the live set to the side they may consume, take them greedily largest-first, and create the change on that same side. Short of the net, an account with no bound mints one leg of the opposite side and a bounded account fails with `InsufficientFunds`. An account absent from the loaded set counts as one that forbids overdraft.

Change names its own owner as its payer, which is what tells it from a leg the account issued (the turnover read needs that).

So selection is the whole proof of both bounds, and nothing re-checks them. The store answers the read rather than the set: `PostingScope::Cover` carries one `Amount`, whose direction is the side selection may consume and whose magnitude is the net it owes (ADR-0037), and a backend answers the largest legs that reach that net, in magnitude order with the posting id as the tie-break (ADR-0037). The caller owes the orientation, and nothing can check it: a net pointing the other way answers the wrong side, and selection then mints or refuses against legs the account holds. `side_to_consume` in `kuatia-core` is the one function that decides the side. That order decides the content address, so one function in `kuatia-storage` holds it for both backends. The SQL read is an equality on the direction column and an order on the magnitude, and it seeks `idx_live_cover` (ADR-0038, migration 021). `compact` bounds how many legs an account holds (ADR-0021). See `doc/performance.md`, which carries the figures.

## Validation steps (validate_and_plan)

1. Non-empty
2. No duplicate consumed PostingIds
3. Consumed postings exist in the immutable record (liveness is re-checked inside the commit transaction, not here)
4. Referenced accounts exist, not frozen, not closed
5. Account snapshot pinning
6. Book policy (if a book is loaded): referenced assets/accounts/flags allowed by the book
7. Per-asset conservation, in two steps: cancel the created legs that offset each other, then sum both sides and compare them as amounts
8. A created magnitude is never negative, and a created leg lands only on an account that may create that side. That is the whole of both balance bounds, and it reads no balance


## Testing

```bash
cargo test          # runs all tests across all crates
cargo test -p kuatia-core   # pure core tests only
cargo test -p kuatia        # integration + commit/concurrency tests
```

## Conventions

- Clarity over cleverness
- **Every read is account scoped** (ADR-0020). No read folds value across accounts. An aggregate keyed by asset, book, flag or time has no shard key, and its cost grows with the ledger. So it is not the library's to answer. `balance`, `balance_exact`, `balance_as_of`, `balances`, `holdings` and `turnover` are the balance surface, each bounded by one account. A trial balance, a balance sheet or a P&L belongs in the application or a read model off the event stream (ADR-0005). An enumeration that returns rows and folds no value (`list_accounts`, the paginated `query_transfers`), and a registry read (`list_assets`, `list_books`), are not aggregates and stay. A cross-account aggregate was built and removed before 0.4.0; do not propose another. One exemption exists and it is named: an administrative operation off the request path can cross every account, because the caller accepts a cost that grows with the ledger and no request waits on it (ADR-0031). `Ledger::verify` is that operation, and `PostingStore::page_live_postings` is the one read on the `Store` trait that no account bounds. A new unbounded read needs the same kind of record, and a request-path read never gets one.
- **Money arithmetic must be exact, wherever it runs** (ADR-0013). Amount columns are native: `NUMERIC(39,0)` on PostgreSQL, a 16-byte order-preserving `BLOB` on SQLite. Over *those* columns the database can add up and compare: `SUM()` on Postgres, the registered `kuatia_i128_sum` aggregate on SQLite, plus `MIN`/`MAX`/`ORDER BY`/range predicates. Both are exact, and both raise on overflow instead of a wrap. `COUNT(*)` for pagination row totals is still fine (it counts rows, not domain values). Everything else stays banned:
  - no floating-point anywhere near an amount (no `AVG`, no `REAL`/`DOUBLE`),
  - no implicit coercion into or out of an amount column (Postgres binds and reads through an explicit `CAST`, SQLite through the 16-byte codec),
  - no arithmetic on an amount stored as text,
  - no aggregate over two assets or two subaccounts,
  - no aggregate that wraps on overflow.

  Everything that is not an exact aggregate over a native amount column is still computed in Rust with `checked_add`/`checked_sub`/`checked_neg`
- No `unwrap()`/`expect()` in production code. Every error bubbles up via `Result`
- Domain types for all identifiers. Never raw integers or byte arrays in public APIs
- Use "Posting" not "Coin" for accounting clarity
- One transfer verb. `TransferBuilder::transfer(debit, credit, amount)` is the only one, and `Ledger::transfer(debit, credit, amount, reference)` is the one-shot for a single movement. Do not reintroduce `pay`, `deposit`, `withdraw` or `movement`
- Every Store sub-trait method must have a conformance test in `store_tests!` macro. A new trait method needs a new test
- **Numbered migrations**. `crates/kuatia-storage-sql/src/migrations/` holds `00N_*.sql`, applied in order and recorded in a `_migrations` ledger, so a second run is a no-op. A schema change appends the next number and never edits a migration that shipped. A change that touches a money column needs a per-dialect pair (`NNN_name.postgres.sql` and `NNN_name.sqlite.sql`, wired as `Migration::PerDialect`), because the column types differ (ADR-0013). Everything else is `Migration::Shared`. SQLite cannot add a `NOT NULL` column without a default, so such a change rebuilds the table, which is what 004, 008, 011, 017 and 020 do. No semicolon belongs in a comment: the runner splits the file on them. Every money column holds a non-negative magnitude with a `CHECK` that says so, and a `SMALLINT` direction column names the side of a posting and of a cached balance, where `0` is a debit (ADR-0038). A turnover column takes no direction, because its own name carries the side. So the one directed value in SQL is the result of `Dialect::money_sum`, and a column is renamed rather than reused when its meaning changes, because a stale `SELECT` is caught by nothing else
- **No AUTOINCREMENT / SERIAL in the database**. All IDs are generated in Rust. Use snowflake-style `i64` IDs with the following bit layout:
  ```
  [0][  40 bits: ms timestamp  ][ 23 bits: CRC32(data) ]
   ^sign (always 0 = positive)
  ```
  - Bit 63: always 0 (keeps i64 positive)
  - Bits 62-23: milliseconds since `KUATIA_EPOCH_MS` (2026-01-01T00:00:00Z), and not the Unix epoch. 40 bits is about 34.8 years forward (until ~2060)
  - Bits 22-0: lower 23 bits of CRC32 of context-specific data (e.g. serialized event)
  - When no data is provided, an internal atomic counter is used (wraps on 23-bit overflow)
  - Implementation: `AutoId` in `kuatia-types/src/autoid.rs`, includes inline CRC32 (IEEE)
  - Generated in Rust, stored as plain `BIGINT`. The DB never assigns IDs
