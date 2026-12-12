# Kuatia — Project Context

## What is this

Kuatia is an append-only, auditable, multi-asset UTXO-style ledger library in Rust. Value is tracked as signed postings — no mutable balance fields. Transfers atomically consume and create postings, enforcing per-asset conservation — the double-entry-style safety invariant (`sum(consumed) == sum(created)` per asset).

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

- **Asset / Amount**: an `Asset` is a registry row (`{ id, code, symbol, decimals }`), written once and never updated, and `decimals` is the scale its written amounts parse at. A caller names one by code: `ledger.asset("EUR", "\u{20ac}", 2)` registers it on first sight and returns the handle, the id is minted in Rust like an account's, `code` is unique, and a code registered at another precision is refused (ADR-0030). `asset_by_id` is the lookup. An `Amount` is a value plus the `Arc<Asset>` it is denominated in, built only by conversion, value first (`(500, usd)` minor units, `("5.00", usd)` written form, `(500, &usd)` to borrow the handle, `usd.amount(..)` from the asset's side through the `Denominate` trait). Everything above the database columns holds one: `Movement`, `Posting`, `NewPosting`, `BalanceProjection`. An amount serializes with its asset, so a stored record decodes with no registry; the content address still hashes the asset id and the value, frozen by a golden vector in `kuatia-core`. `Cent` is in no public signature, and the other crates reach it through `kuatia_types::internals`; a caller uses `Display`, the checked arithmetic, or `minor_units() -> i128`. `AssetId` stays public as an asset's name. An unregistered asset has no amount: commits and balance reads of one fail (ADR-0028, ADR-0029).
- **Posting**: signed amount of one asset owned by one account. State is live-index membership, so it is Live (unspent) or Spent, with nothing in between.
- **Movement**: the fundamental unit of intent, an `Amount` moving from one account to another. There is one verb: a caller writes `.transfer(debit, credit, ("5.00", usd))`, or `ledger.transfer(debit, credit, ("5.00", usd), reference)` for a single-movement transfer with no builder (ADR-0033). A payment, a deposit and a withdrawal are the same call, and the balance constraint of the debit account is what tells them apart. The amount is always positive, because a posting takes its sign from the side it lands on. The stored `Movement { from, to, amount }` keeps the id and the value apart, because the postings it resolves into carry an `AssetId` and because a `Movement` must stay deserializable while an `Amount` cannot be.
- **Envelope**: concrete postings to consume and create — the resolved form of movements.
- **Conservation**: for each asset, `sum(consumed) == sum(created)`.
- **Balance constraint**: two per-account flags. `AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT` is a floor at zero: the balance may not go negative and the account may not hold a negative posting. `AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT` is the mirror ceiling at zero: the balance may not go positive (ADR-0035). The ceiling bounds the balance alone and never a posting, because a positive posting is what every credit creates. Default (no flag): unbounded in both directions. Both flags at once are refused by `create_account`, as `LedgerError::ConflictingBalanceConstraints`: the floor forbids a negative posting too, so the pair leaves an account unable to hold a posting of either sign. Construct with `Account::debit_must_not_exceed_credit(id)` and `Account::credit_must_not_exceed_debit(id)`; query with `forbids_overdraft()` and `forbids_surplus()`. There is no bounded floor and no bounded ceiling, and no system/external policy label.
- **Atomic storage commit**: the `Store` applies a whole transfer in one transaction via `CommitStore::commit_envelope` (and a whole account-version transition via `commit_transition`). The pure core validates first; the transaction re-checks the stateful guards inside it — double-spend, freeze/close, and the balance floor and ceiling — so they are strict, not best-effort. `commit(transfer)` = resolve (read-only) then `commit_envelope`; `reverse()` builds a reversal envelope and runs the same path. A crash leaves no half-applied state, so there is no write-ahead log and no recovery. See [doc/adr/0023-atomic-storage-commit.md](doc/adr/0023-atomic-storage-commit.md) (supersedes 0003). `commit_envelope` is the only way a posting is ever written and `commit_transition` the only way a version is ever appended, so no caller can skip the guards (ADR-0025). Everything else on `Store` reads, apart from `create_account`, `create_book`, `append_event` and `append_balance_projection`.

## Architecture

- **Pure core / async layer separation**: kuatia-core has zero IO, fully deterministic, testable with golden vectors. kuatia adds the async Store trait and the commit engine.
- **Atomic commit path**: `commit(transfer)` = resolve (read-only) → validate in the pure core → `store.commit_envelope(..)`, one transaction that spends the consumed postings, inserts the created ones, stores the transfer, and appends the committed event. `reverse()` builds a reversal envelope and runs the same path. There is one commit path.
- **In-transaction guards**: the store re-checks double-spend (the delete-affected-count is the atomic single-winner claim), freeze/close (over the involved accounts), and the balance floor and ceiling (one exact aggregate over the live rows, ADR-0024) inside the commit transaction. An account with neither balance flag is not read there. A domain rejection is a typed `CommitRejection` the ledger maps back to a `LedgerError`.
- **No recovery**: because a commit is all-or-nothing, a crash leaves no half-applied state. There is no `PendingSaga`, no `SagaStore`, and no `Ledger::recover()`. Multi-transfer composition is a plain LIFO runner (`workflow::run_transfers`) over `commit`/`reverse`, not a saga VM.
- **Content-addressed transfers**: TransferId = double-SHA-256 of canonical bytes. Provides idempotency and tamper evidence.
- **Append-only accounts**: versioned, never modified in place. Snapshot pinning (validate-time) prevents TOCTOU races; the two balance bounds and the freeze/close guards are re-checked strictly inside the atomic commit transaction (ADR-0023), not just at validate time.
- **Store uses `Arc<dyn Store>`**: Ledger is non-generic.

## Resolve algorithm

Two-pass:
1. For each movement, create output posting on `to` and accumulate net debit on `from`.
2. For each (account, asset) with positive net debit, read the flag of the account. Selection exists to prove an account holds what it owes (ADR-0034), so an account that permits overdraft proves nothing: create one negative posting for the whole net debit, consume nothing, and read no postings. An account that forbids overdraft selects postings (greedy largest-first), computes change, and fails with `InsufficientFunds` when its positive postings do not cover the debit. An account absent from the loaded set counts as one that forbids overdraft.

So only an account that forbids overdraft has its live postings read. A deposit costs one account row and no postings, which is the cost the deleted `deposit` verb bought by netting to zero. The live set of an account that permits overdraft therefore only grows; `ledger.compact(account, asset)` folds it, and a balance read folds it in the background past `compaction_threshold`.

## Validation steps (validate_and_plan)

1. Non-empty
2. No duplicate consumed PostingIds
3. Consumed postings exist in the immutable record (liveness is re-checked inside the commit transaction, not here)
4. Referenced accounts exist, not frozen, not closed
5. Account snapshot pinning
6. Book policy (if a book is loaded): referenced assets/accounts/flags allowed by the book
7. Per-asset conservation
8. Negative postings forbidden only on accounts with `DEBIT_MUST_NOT_EXCEED_CREDIT` (allowed on overdraft-permitting accounts)
9. Balance bounds: `>= 0` for an account with `DEBIT_MUST_NOT_EXCEED_CREDIT`, `<= 0` for one with `CREDIT_MUST_NOT_EXCEED_DEBIT`, exactly `0` for one with both. `constrained_balance_keys` names the accounts to load a balance for, and the loader, its under-fetch guard and the check all read it

## Testing

```bash
cargo test          # runs all tests across all crates
cargo test -p kuatia-core   # pure core tests only
cargo test -p kuatia        # integration + commit/concurrency tests
```

## Conventions

- Clarity over cleverness
- **Every read is account scoped** (ADR-0031). No read folds value across accounts: an aggregate keyed by asset, book, flag or time has no shard key and its cost grows with the ledger, so it is not the library's to answer. `balance`, `balance_exact`, `balance_as_of`, `balances` and `holdings` are the balance surface, each bounded by one account. A trial balance, a balance sheet or a P&L belongs in the application or a read model off the event stream (ADR-0010). Enumerations that return rows without folding value (`list_accounts`, the paginated `query_transfers`) and registry reads (`list_assets`, `list_books`) are not aggregates and stay. A cross-account aggregate was built and removed before 0.4.0; do not propose another.
- **Money arithmetic must be exact, wherever it runs** (ADR-0024). Amount columns are native: `NUMERIC(39,0)` on PostgreSQL, a 16-byte order-preserving `BLOB` on SQLite. Over *those* columns the database may add up and compare: `SUM()` on Postgres, the registered `kuatia_i128_sum` aggregate on SQLite, plus `MIN`/`MAX`/`ORDER BY`/range predicates. Both are exact and raise on overflow rather than wrapping. `COUNT(*)` for pagination row totals is still fine (it counts rows, not domain values). Everything else stays banned: no floating-point anywhere near an amount (no `AVG`, no `REAL`/`DOUBLE`), no implicit coercion into or out of an amount column (Postgres binds and reads through an explicit `CAST`, SQLite through the 16-byte codec), no arithmetic on an amount stored as text, no aggregate mixing assets or subaccounts, and no aggregate that wraps on overflow. Everything that is not an exact aggregate over a native amount column is still computed in Rust with `checked_add`/`checked_sub`/`checked_neg`
- No `unwrap()`/`expect()` in production code — all errors bubble up via `Result`
- Domain types for all identifiers — never raw integers or byte arrays in public APIs
- Use "Posting" not "Coin" for accounting clarity
- One transfer verb. `TransferBuilder::transfer(debit, credit, amount)` is the only one, and `Ledger::transfer(debit, credit, amount, reference)` is the one-shot for a single movement. Do not reintroduce `pay`, `deposit`, `withdraw` or `movement`
- Every Store sub-trait method must have a conformance test in `store_tests!` macro — new trait methods require new tests
- **No AUTOINCREMENT / SERIAL in the database** — all IDs are generated in Rust. Use snowflake-style `i64` IDs with the following bit layout:
  ```
  [0][  40 bits: ms timestamp  ][ 23 bits: CRC32(data) ]
   ^sign (always 0 = positive)
  ```
  - Bit 63: always 0 (keeps i64 positive)
  - Bits 62–23: milliseconds since `KUATIA_EPOCH_MS` (2026-01-01T00:00:00Z), not the Unix epoch — 40 bits ≈ 34.8 years going forward (until ~2060)
  - Bits 22–0: lower 23 bits of CRC32 of context-specific data (e.g. serialized event)
  - When no data is provided, an internal atomic counter is used (wraps on 23-bit overflow)
  - Implementation: `AutoId` in `kuatia-types/src/autoid.rs`, includes inline CRC32 (IEEE)
  - Generated in Rust, stored as plain `BIGINT` — the DB never assigns IDs
