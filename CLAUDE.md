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

- **Asset / Amount**: an `Asset` is a registry row (`{ id, code, symbol, decimals }`), written once and never updated, and `decimals` is the scale its written amounts parse at. A caller names one by code. `ledger.asset("EUR", "\u{20ac}", 2)` registers it on first sight and returns the handle. The id is minted in Rust like an account's, `code` is unique, and a code registered at another precision is refused (ADR-0022). `asset_by_id` is the lookup. An `Amount` is a value plus the `Arc<Asset>` it is denominated in, and only a conversion builds one. The value comes first: `(500, usd)` for minor units, and `("5.00", usd)` for the written form. `(500, &usd)` borrows the handle, and `usd.amount(..)` works from the asset's side through the `Denominate` trait. Everything above the database columns holds one: `Movement`, `Posting`, `NewPosting`, `BalanceProjection`. An amount serializes with its asset, so a stored record decodes with no registry. The content address still hashes the asset id and the value, and a golden vector in `kuatia-core` freezes that. `Cent` is in no public signature, and the other crates reach it through `kuatia_types::internals`; a caller uses `Display`, the checked arithmetic, or `minor_units() -> i128`. `AssetId` stays public as an asset's name. An unregistered asset has no amount: commits and balance reads of one fail (ADR-0020, ADR-0021).
- **Posting**: a quantity of one asset on one side of the book, owned by one account. `Posting { id, owner, side, amount }`, where `side` is `Side::Debit` or `Side::Credit` and `amount` is a magnitude that is never negative (ADR-0030). The side is a constructor and not a sign bit, so arithmetic can produce a wrong magnitude and never an inverted entry. `signed()` applies the side where a signed value is what the work needs: the conservation fold, an amount column, and the hash preimage. `Side::split` is the inverse, and a storage read takes it. `Posting::new` refuses a negative magnitude. State is live-index membership, so a posting is Live (unspent) or Spent, with nothing in between.
- **Movement**: the fundamental unit of intent, an `Amount` moving from one account to another. There is one verb: a caller writes `.transfer(debit, credit, ("5.00", usd))`, or `ledger.transfer(debit, credit, ("5.00", usd), reference)` for a single-movement transfer with no builder (ADR-0025). A payment, a deposit and a withdrawal are the same call, and the balance constraint of the debit account is what tells them apart. The amount is always positive, because the side a posting lands on carries the direction. The stored `Movement { from, to, amount }` keeps the id and the value apart. The postings it resolves into carry an `AssetId`, and a `Movement` must stay deserializable while an `Amount` cannot be.
- **Envelope**: concrete postings to consume and create, which is the resolved form of movements.
- **Conservation**: for each asset, `sum(consumed) == sum(created)` over the signed form of each leg. The two sides of an envelope are not the two sides of the book. A consumed posting is a deleted credit leg, and a change posting is a credit leg with no business counterpart. So this check does not read as a trial balance, and a deposit satisfies it as zero against zero. The gross pair comes from the per-account delta instead (`kuatia_core::totals`), which reports that deposit as 500 against 500.
- **Normal side**: `AccountFlags::CREDIT_NORMAL` declares that an account is normally net credited, and it enforces nothing (ADR-0031). Debit normal is the default. A signed balance is a net credit position, which is the arithmetic the ledger needs and not how a report reads. So `ledger.balance_in_normal_side(account, asset)` orients it, and a figure that comes back negative is a contra balance. It conflicts with no balance bound.
- **Turnover**: `ledger.turnover(account, asset)` returns the gross debit and credit of one account over its whole history, as `kuatia_core::Totals` (ADR-0032). A balance says where an account stands and a turnover says how much passed through it. Both totals are magnitudes and neither ever falls. The pair counts the legs that face a counterparty. Those are a created credit leg with a `payer`, and a consumed debit leg. The debit side comes from the balance. So change counts on neither side, a compaction counts as nothing, and value routed through a clearing account counts on both. A cache point stores the pair beside the balance.
- **Balance constraint**: two per-account flags. `AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT` is a floor at zero: the balance must not go negative, and the account must not take a debit leg. `AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT` is the mirror ceiling at zero: the balance must not go positive (ADR-0027). The ceiling bounds the balance alone and never a posting, because a credit leg is what every credit creates. Default (no flag): unbounded in both directions. Both flags at once are refused by `create_account`, as `LedgerError::ConflictingBalanceConstraints`. The floor forbids a debit leg too, so the pair leaves an account unable to hold a posting of either side. `AccountFlags::BALANCE_MUST_NET_TO_ZERO` is the third: a clearing or suspense account, bounded at exactly zero (ADR-0033). It bounds the balance and never a posting, so value passes through inside one entry and settles in none. An entry that would leave value behind is refused as `NotCleared`. It is refused beside either constraint as `LedgerError::RedundantBalanceConstraint`, because a constraint that permits a range could never reject anything the clearing rule admits. Construct with `Account::debit_must_not_exceed_credit(id)`, `Account::credit_must_not_exceed_debit(id)` and `Account::balance_must_net_to_zero(id)`; query with `forbids_overdraft()`, `forbids_surplus()` and `must_net_to_zero()`. There is no bounded floor and no bounded ceiling, and no system/external policy label.
- **Atomic storage commit**: the `Store` applies a whole transfer in one transaction via `CommitStore::commit_envelope` (and a whole account-version transition via `commit_transition`). The pure core validates first. The transaction re-checks the stateful guards inside it, which are double-spend, freeze/close and the three balance bounds, so they are strict and not best-effort. `commit(transfer)` = resolve (read-only) then `commit_envelope`; `reverse()` builds a reversal envelope and runs the same path. A crash leaves no half-applied state, so there is no write-ahead log and no recovery. See [doc/adr/0015-atomic-storage-commit.md](doc/adr/0015-atomic-storage-commit.md). `commit_envelope` and `commit_batch` are the only ways a posting is ever written, and both run the same per-envelope sequence over `tx::apply_envelope`. `commit_transition` is the only way a version is ever appended, so no caller can skip the guards (ADR-0017). Everything else on `Store` reads, apart from `create_account`, `create_asset`, `create_book`, `append_event` and `append_balance_projection`.

## Architecture

- **Pure core / async layer separation**: kuatia-core has zero IO, fully deterministic, testable with golden vectors. kuatia adds the async Store trait and the commit engine.
- **Atomic commit path**: `commit(transfer)` = resolve (read-only) → validate in the pure core → `store.commit_envelope(..)`. That one transaction spends the consumed postings, inserts the created ones, stores the transfer, and appends the committed event. `reverse()` builds a reversal envelope and runs the same path. `commit_all(transfers)` applies several transfers in one transaction over `store.commit_batch(..)`, which runs that same per-envelope sequence once per transfer (ADR-0029). So there is one envelope sequence, reached through two store methods.
- **In-transaction guards**: the store re-checks three things inside the commit transaction. Double-spend comes first, and the delete-affected-count is the atomic single-winner claim. Freeze/close covers the involved accounts. The three balance bounds cost one exact aggregate over the live rows (ADR-0016). An account with no balance flag is not read there. A domain rejection is a typed `CommitRejection` the ledger maps back to a `LedgerError`.
- **No recovery**: because a commit is all-or-nothing, a crash leaves no half-applied state. There is no `PendingSaga`, no `SagaStore`, and no `Ledger::recover()`. Multi-transfer composition is a plain LIFO runner (`workflow::run_transfers`) over `commit`/`reverse`, not a saga VM.
- **Content-addressed transfers**: TransferId = double-SHA-256 of canonical bytes. Provides idempotency and tamper evidence.
- **Append-only accounts**: versioned, never modified in place. Snapshot pinning (validate-time) prevents TOCTOU races. The three balance bounds and the freeze/close guards are re-checked strictly inside the atomic commit transaction (ADR-0015), and not at validate time alone.
- **Store uses `Arc<dyn Store>`**: Ledger is non-generic.

## Resolve algorithm

Two-pass:
1. For each movement, create output posting on `to` and accumulate net debit on `from`.
2. For each (account, asset) with positive net debit, read the flag of the account. Selection exists to prove an account holds what it owes (ADR-0026), so an account that permits overdraft proves nothing. Create one debit posting for the whole net debit, consume nothing, and read no postings. An account that forbids overdraft selects its credit postings (greedy largest-first), computes change, and fails with `InsufficientFunds` when they do not cover the debit. An account absent from the loaded set counts as one that forbids overdraft.

So only an account that forbids overdraft has its live postings read. A deposit costs one account row and no postings, which is the cost the deleted `deposit` verb bought by netting to zero. The live set of an account that permits overdraft therefore only grows. `ledger.compact(account, asset)` folds it, and a balance read folds it in the background past `compaction_threshold`.

## Validation steps (validate_and_plan)

1. Non-empty
2. No duplicate consumed PostingIds
3. Consumed postings exist in the immutable record (liveness is re-checked inside the commit transaction, not here)
4. Referenced accounts exist, not frozen, not closed
5. Account snapshot pinning
6. Book policy (if a book is loaded): referenced assets/accounts/flags allowed by the book
7. Per-asset conservation
8. A created magnitude is never negative, and a debit leg is forbidden only on an account with `DEBIT_MUST_NOT_EXCEED_CREDIT` (allowed on an overdraft-permitting account)
9. Balance bounds: `>= 0` for an account with `DEBIT_MUST_NOT_EXCEED_CREDIT`, `<= 0` for one with `CREDIT_MUST_NOT_EXCEED_DEBIT`, exactly `0` for one with `BALANCE_MUST_NET_TO_ZERO`. `constrained_balance_keys` names the accounts to load a balance for, and the loader, its under-fetch guard and the check all read it

## Testing

```bash
cargo test          # runs all tests across all crates
cargo test -p kuatia-core   # pure core tests only
cargo test -p kuatia        # integration + commit/concurrency tests
```

## Conventions

- Clarity over cleverness
- **Every read is account scoped** (ADR-0023). No read folds value across accounts. An aggregate keyed by asset, book, flag or time has no shard key, and its cost grows with the ledger. So it is not the library's to answer. `balance`, `balance_exact`, `balance_as_of`, `balance_in_normal_side`, `balances`, `holdings` and `turnover` are the balance surface, each bounded by one account. A trial balance, a balance sheet or a P&L belongs in the application or a read model off the event stream (ADR-0005). An enumeration that returns rows and folds no value (`list_accounts`, the paginated `query_transfers`), and a registry read (`list_assets`, `list_books`), are not aggregates and stay. A cross-account aggregate was built and removed before 0.4.0; do not propose another. One exemption exists and it is named: an administrative operation off the request path can cross every account, because the caller accepts a cost that grows with the ledger and no request waits on it (ADR-0038). `Ledger::verify` is that operation, and `PostingStore::page_live_postings` is the one read on the `Store` trait that no account bounds. A new unbounded read needs the same kind of record, and a request-path read never gets one.
- **Money arithmetic must be exact, wherever it runs** (ADR-0016). Amount columns are native: `NUMERIC(39,0)` on PostgreSQL, a 16-byte order-preserving `BLOB` on SQLite. Over *those* columns the database can add up and compare: `SUM()` on Postgres, the registered `kuatia_i128_sum` aggregate on SQLite, plus `MIN`/`MAX`/`ORDER BY`/range predicates. Both are exact, and both raise on overflow instead of a wrap. `COUNT(*)` for pagination row totals is still fine (it counts rows, not domain values). Everything else stays banned:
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
- **Numbered migrations**. `crates/kuatia-storage-sql/src/migrations/` holds `00N_*.sql`, applied in order and recorded in a `_migrations` ledger, so a second run is a no-op. A schema change appends the next number and never edits a migration that shipped. A change that touches a money column needs a per-dialect pair (`NNN_name.postgres.sql` and `NNN_name.sqlite.sql`, wired as `Migration::PerDialect`), because the column types differ (ADR-0016). Everything else is `Migration::Shared`. SQLite cannot add a `NOT NULL` column without a default, so such a change rebuilds the table, which is what 004, 008, 011 and 017 do. No semicolon belongs in a comment: the runner splits the file on them. Existing rows keep their meaning, and a posting needs no conversion for the side tag. The amount column holds the signed value, and a read splits it into a `Side`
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
