# SQL storage schema

Reference for the tables that `kuatia-storage-sql` creates. This is the composed
end-state after a replay of every migration in
`crates/kuatia-storage-sql/src/migrations/`, from `001_init` through
`018_canonical_version`. It also covers the `_migrations` bookkeeping table,
which `crates/kuatia-storage-sql/src/migrate.rs` creates.

This reference must stay current, so update it when a migration lands. For the
*reason* the schema looks this way, read the ADRs it links to and not this file.

Ground rules that keep the catalog terse:

- **The store is a simple record-keeper, so the schema declares no foreign
  key.** Every cross-table relationship below is logical, and Rust enforces it
  rather than the database. A posting's identity is `transfer_id + idx`.
  `account_head` names the current `accounts` version. The link between an
  account and a transfer is an explicit index table. See
  the dumb-storage saga recovery.
- **Every payload and hash column is `TEXT`.** A content-addressed id and an
  opaque saga byte string are lower-case hex. A JSON payload is its `TEXT`
  serialization. The store never does arithmetic on any of them.
- **A money column is backend-native, and SQL can sum those columns alone.** An
  amount is `NUMERIC(39,0)` on PostgreSQL and a 16-byte `BLOB` on SQLite. Both
  stay at full `i128` width, whichever width the `i128` cargo feature selects.
  Both forms order and compare numerically, and both sum exactly. A money column
  holds a magnitude, so a balance sum has to apply the direction column beside
  it: Postgres uses a `CASE` inside `SUM()`, and SQLite the registered
  `kuatia_i128_directed_sum` aggregate, which raises on overflow rather than a
  wrap. Rust still computes everything else.
  `AMOUNT` in the diagram below stands for this pair of types. See
  [ADR-0013](adr/0013-native-money-columns.md).
- **Every id is a Rust-minted `BIGINT`.** There is no `AUTOINCREMENT` and no
  `SERIAL`. A snowflake id comes from `AutoId`. See
  [ADR-0009](adr/0009-fixed-width-account-code.md).
- The DDL is identical on SQLite and PostgreSQL, through `sqlx::Any`, except for
  the money columns, whose native types differ. That divergence lives in the
  `Dialect` seam and in the per-backend halves of `011_native_amounts`.

The design rationale lives in five records:

- the active and reserved index tables
- [ADR-0010 (append-only hot
  indexes)](adr/0010-correctness-first-append-only-hot-indexes.md)
- the merged live-posting table
- [ADR-0011 (cached balance projection)](adr/0011-cached-balance-projection.md)
- [ADR-0003 (conformance-tested
  storage)](adr/0003-conformance-tested-storage.md)

## Entity relationships

An edge is **logical only**, because no `FOREIGN KEY` constraint exists. The
labels name how the ledger relates the rows in Rust.

```mermaid
erDiagram
    accounts {
        BIGINT id PK
        BIGINT subaccount PK
        BIGINT version PK
        INTEGER flags
        BIGINT book
        TEXT metadata
    }
    account_head {
        BIGINT id PK
        BIGINT subaccount PK
        BIGINT version
    }
    postings {
        TEXT transfer_id PK
        SMALLINT idx PK
        BIGINT owner
        BIGINT subaccount
        INTEGER asset
        AMOUNT value
    }
    live_postings {
        TEXT transfer_id PK
        SMALLINT idx PK
        BIGINT owner
        BIGINT subaccount
        INTEGER asset
        AMOUNT value
    }
    transfers {
        TEXT id PK
        TEXT transfer
        TEXT receipt
        BIGINT created_at
        BIGINT book
        BIGINT value_date
        SMALLINT canonical_version
    }
    transfer_accounts {
        TEXT transfer_id PK
        BIGINT account_id PK
        BIGINT subaccount PK
        BIGINT created_at
    }
    books {
        BIGINT id PK
        TEXT name
        TEXT data
    }
    assets {
        INTEGER id PK
        TEXT code
        TEXT data
    }
    balance_projection {
        BIGINT id PK
        BIGINT account
        BIGINT subaccount
        INTEGER asset
        AMOUNT balance
        AMOUNT debit_total
        AMOUNT credit_total
        BIGINT watermark
    }
    events {
        BIGINT seq PK
        BIGINT timestamp
        TEXT kind
        TEXT data
        TEXT dedup_key UK
    }
    migrations {
        TEXT name PK
    }

    accounts        ||--|| account_head       : "head -> current version"
    accounts        }o--|| books              : "book id"
    transfers       ||--o{ transfer_accounts  : "id = transfer_id"
    accounts        ||--o{ transfer_accounts  : "account_id + subaccount"
    transfers       ||--o{ postings           : "id = transfer_id"
    postings        ||--o| live_postings      : "live index copy"
    accounts        ||--o{ balance_projection : "account + subaccount"
```

(The `_migrations` table is shown as `migrations`; Mermaid entity names cannot
start with an underscore.)

## Accounts

Append-only, versioned accounts with a head pointer. Owned by `account.rs`
(`AccountStore`). See [ADR-0007 (subaccounts)](adr/0007-subaccounts.md) and
the write-ahead account transition.

### `accounts`

Every account version is an immutable row; a new version is appended, never
updated in place. `metadata` is JSON.

| Column | Type | Key | Purpose |
|---|---|---|---|
| `id` | `BIGINT` | PK | Base account id. |
| `subaccount` | `BIGINT` | PK | Subaccount code (`0` = base). |
| `version` | `BIGINT` | PK | Monotonic version; the chain is gap-free. |
| `flags` | `INTEGER` | | `AccountFlags` bitfield (frozen/closed/inflight, `DEBIT_MUST_NOT_EXCEED_CREDIT`, `CREDIT_MUST_NOT_EXCEED_DEBIT`). |
| `book` | `BIGINT` | | Owning book id. |
| `metadata` | `TEXT` | | JSON key/value metadata. |

- **Primary key**: `(id, subaccount, version)`.

### `account_head`

One row per account, and it names that account's current version. So a lookup is
one indexed join rather than a scan of the version chain. The store maintains it
by a delete and an insert, never by an `UPDATE`.

| Column | Type | Key | Purpose |
|---|---|---|---|
| `id` | `BIGINT` | PK | Base account id. |
| `subaccount` | `BIGINT` | PK | Subaccount code. |
| `version` | `BIGINT` | | The current version in `accounts`. |

- **Primary key**: `(id, subaccount)`.

## Postings

A posting is a quantity of one asset on one side, owned by one (sub)account, identified
by `(transfer_id, idx)`. The immutable `postings` record is the source of truth
for history. One `live_postings` hot table holds a full row copy of the unspent
set, so a read of what is spendable never merges back to history.

The ledger *derives* a posting's state from `live_postings` membership. A row
present there is `Live`. A row in `postings` alone is `Spent`. A row in neither
is `Missing`. Owned by `posting.rs` (`PostingStore`). See the active and reserved index tables,
[ADR-0010 (full-row hot
copies)](adr/0010-correctness-first-append-only-hot-indexes.md), the merged live-posting table, [ADR-0014 (one
live set)](adr/0014-one-live-set-no-reservations.md).

**Why one hot table with full-row copies?** The index held only ids in two
tables at the start (the active and reserved index tables).
[ADR-0010](adr/0010-correctness-first-append-only-hot-indexes.md) moved to
full-row copies. the merged live-posting table merged
the active and reserved tables into one `live_postings`.
[ADR-0014](adr/0014-one-live-set-no-reservations.md) then dropped the
`reservation` column that had told them apart.

The hot read asks what an account can spend in one asset, and
`get_postings_by_account`, `query_postings` and the balance sum all ask it. The
data columns sit in `live_postings`, so that table can hold
`idx_live_owner(owner, subaccount, asset)`. A live read is then one index scan
over a small table. It needs no join back to history and no `UNION`, because the
index *is* the table.

Posting selection asks a narrower question: the largest legs of one side that
cover a net ([ADR-0037](adr/0037-a-selection-read-answers-a-covering-prefix.md)).
That is an order and a limit, and `idx_live_owner` answers neither, so the
engine matched the account and then sorted the whole bucket.
`idx_live_cover(owner, subaccount, asset, direction, magnitude DESC)` is what
makes it a seek ([ADR-0038](adr/0038-a-money-column-is-a-magnitude.md),
migration 021, over the index migration 019 first added).

The duplication is safe, because the copied columns are immutable. The ledger
inserts and deletes a `live_postings` row and never updates one, and a
`postings` row never changes. So a copy cannot drift from its value row.

The duplication is also bounded and disposable. Only the live set has a copy,
because a spent posting lives in `postings` alone. `live_postings` is
rebuildable from `postings` plus the transfer log, so a corrupt or stale index
is a rebuild and not a loss.

### `postings`

The immutable record. A row here that is absent from `live_postings` is Spent.

| Column | Type | Key | Purpose |
|---|---|---|---|
| `transfer_id` | `TEXT` | PK | Creating transfer's id (hex). |
| `idx` | `SMALLINT` | PK | Position within that transfer. |
| `owner` | `BIGINT` | | Owning base account id. |
| `subaccount` | `BIGINT` | | Owning subaccount code. |
| `asset` | `INTEGER` | | Asset id. |
| `magnitude` | `NUMERIC(39,0)` / `BLOB` | | The magnitude of the posting, never negative and checked. Stored natively: `NUMERIC(39,0)` on PostgreSQL, the 16-byte order-preserving encoding on SQLite. Read a SQLite one with `kuatia_i128_to_text(magnitude)`. |
| `direction` | `SMALLINT` | | The side the leg lands on: `0` is a debit and `1` is a credit, which is the declaration order of `Direction`. A sign is not a direction anywhere in this schema (ADR-0038). |

- **Primary key**: `(transfer_id, idx)`.
- **Index**: `idx_postings_owner (owner, subaccount, asset)`.

### `live_postings`

The live-set hot copy. A posting sits here while it is spendable. An atomic
commit deletes the consumed row directly, which makes the posting `Spent`. So
membership is the whole of its state. Rebuildable from `postings` and the
transfer log.

| Column | Type | Key | Purpose |
|---|---|---|---|
| `transfer_id` | `TEXT` | PK | Posting id (hex). |
| `idx` | `SMALLINT` | PK | Position within the transfer. |
| `owner` | `BIGINT` | | Owning base account id. |
| `subaccount` | `BIGINT` | | Owning subaccount code. |
| `asset` | `INTEGER` | | Asset id. |
| `magnitude` | `NUMERIC(39,0)` / `BLOB` | | The magnitude of the posting, never negative and checked. Stored natively: `NUMERIC(39,0)` on PostgreSQL, the 16-byte order-preserving encoding on SQLite. Read a SQLite one with `kuatia_i128_to_text(magnitude)`. |
| `direction` | `SMALLINT` | | The side the leg lands on: `0` is a debit and `1` is a credit, which is the declaration order of `Direction`. A sign is not a direction anywhere in this schema (ADR-0038). |

- **Primary key**: `(transfer_id, idx)`.
- **Indexes**: `idx_live_owner (owner, subaccount, asset)`,
  `idx_live_cover (owner, subaccount, asset, direction, magnitude DESC)`. The
  second one serves posting selection, which reads one side in magnitude order
  and stops at the net. The side is an equality term ahead of the magnitude, so
  the whole predicate is an equality prefix and the order comes out of the index
  on both sides of the book. Descending for the same reason on either side: a
  magnitude never has a sign, and selection always wants the largest legs first.

## Transfers

Committed envelope records and the account index that finds them. Owned by
`transfer.rs` (`TransferStore`).

### `transfers`

| Column | Type | Key | Purpose |
|---|---|---|---|
| `id` | `TEXT` | PK | Content-addressed envelope id (hex). |
| `transfer` | `TEXT` | | The `Envelope` as JSON. |
| `receipt` | `TEXT` | | The `Receipt` as JSON. |
| `created_at` | `BIGINT` | | Unix millis when this entry was committed (default `0`). The ledger's own clock, or the instant an import supplies for an entry its source ledger already recorded. The balance cache folds its tail against it (ADR-0011), so a supplied value at or below an existing cache point is refused (ADR-0030). |
| `book` | `BIGINT` | | Owning book id (default `0`). |
| `value_date` | `BIGINT` | | Days since 1970-01-01 for the day this entry takes effect; `NULL` means the day it was committed. A filterable projection of `Envelope.value_date`, written at commit and never read back (ADR-0016). |
| `canonical_version` | `SMALLINT` | | The `CANONICAL_VERSION` that wrote this row, which is part of the hash preimage. Nullable: a row written before migration 018 cannot say which version it used, and the audit walk calls such a row unverifiable rather than tampered (ADR-0031). |

- **Primary key**: `id`.
- **Indexes**: `idx_transfers_created_at (created_at)`,
  `idx_transfers_book (book)`, `idx_transfers_value_date (value_date)`.

### `transfer_accounts`

The account -> transfer index; the caller supplies the involved set, the store
does no computation.

| Column | Type | Key | Purpose |
|---|---|---|---|
| `transfer_id` | `TEXT` | PK | The transfer id (hex). |
| `account_id` | `BIGINT` | PK | An involved base account id. |
| `subaccount` | `BIGINT` | PK | The involved subaccount code. |
| `created_at` | `BIGINT` | | A copy of `transfers.created_at`, written in the same transaction as the row and never updated. The tail read of the balance cache asks for one account's transfers since a watermark, and the account and the time lived in different tables, so no index could answer it (ADR-0016). |

- **Primary key**: `(transfer_id, account_id, subaccount)`.
- **Indexes**: `idx_xfer_acct (account_id, subaccount)`,
  `idx_xfer_acct_time (account_id, subaccount, created_at)`.

## Ledger plumbing

Migration `010_drop_sagas` dropped the `sagas` write-ahead table. A commit and
an account transition are each one atomic store transaction now (ADR-0012, which
supersedes the dumb-storage saga recovery). So no half-applied state exists for a write-ahead record
to recover.

### `events`

The append-only ledger event log, idempotent on the dedup key. Owned by
`event.rs` (`EventStore`). See [ADR-0005 (event stream vs transfer
log)](adr/0005-event-stream-vs-transfer-log.md).

| Column | Type | Key | Purpose |
|---|---|---|---|
| `seq` | `BIGINT` | PK | Monotonic sequence number. |
| `timestamp` | `BIGINT` | | Unix millis of the event. |
| `kind` | `TEXT` | | Event kind tag (JSON). |
| `data` | `TEXT` | | The full `LedgerEvent` as JSON. |
| `dedup_key` | `TEXT` | UNIQUE | Stable key; a replayed event returns the existing `seq`. |

- **Primary key**: `seq`. **Unique**: `dedup_key`.

### `books`

Book definitions (asset/account/flag policy) as JSON. Owned by `book.rs`
(`BookStore`). A book is a transfer policy scope and not the journal. See
[journaling.md](journaling.md).

| Column | Type | Key | Purpose |
|---|---|---|---|
| `id` | `BIGINT` | PK | Book id. |
| `name` | `TEXT` | | Human-readable name. |
| `data` | `TEXT` | | The `Book` (with its `BookPolicy`) as JSON. |

- **Primary key**: `id`.

### `assets`

The asset registry: what each `AssetId` means and the decimal places its amounts
are written at. Owned by `asset.rs` (`AssetStore`). A row is inserted once and
never updated, which is what lets the ledger cache one for the life of the
process. See [ADR-0017 (an amount carries its
asset)](adr/0017-amount-carries-its-asset.md).

| Column | Type | Key | Purpose |
|---|---|---|---|
| `id` | `INTEGER` | PK | Asset id, a `u32` the ledger mints (ADR-0019). |
| `code` | `TEXT` | | Short code (`USD`), duplicated out of `data` to stay readable in a query. |
| `data` | `TEXT` | | The `Asset` as JSON. |

- **Primary key**: `id`.
- **Index**: `idx_assets_code (code)`, unique. A code is how a caller names an
  asset (ADR-0019), so two rows must not share one. Without the index, a
  get-or-create keyed on the code could register a second EUR under another id
  and split every balance in it.

A posting read left-joins this table to rebuild the amount it returns, since a
posting carries an amount and an amount carries its asset. The join is
deliberately a left join and there is no foreign key. An inner join would
quietly drop a posting whose asset is absent. A left join fails the decode
instead and says so. The invariant lives at the commit, which resolves every
asset a transfer moves value in (ADR-0018).

### `balance_projection`

Append-only balance cache points: each row snapshots one
`(account, subaccount, asset)` balance and turnover at a commit-time watermark.
Rows are only inserted; a read picks the highest-id row at or before a
watermark. A derived, rebuildable accelerator, never authoritative. Owned by
`projection.rs` (`BalanceProjectionStore`). See
[ADR-0011](adr/0011-cached-balance-projection.md) and
[ADR-0026](adr/0026-the-turnover-of-an-account.md).

| Column | Type | Key | Purpose |
|---|---|---|---|
| `id` | `BIGINT` | PK | Rust-minted monotonic id (tie-breaker for equal watermarks). |
| `account` | `BIGINT` | | Base account id. |
| `subaccount` | `BIGINT` | | Subaccount code. |
| `asset` | `INTEGER` | | Asset id. |
| `balance_magnitude` | `NUMERIC(39,0)` / `BLOB` | | The magnitude of the cached balance, stored natively (see `postings.magnitude`). |
| `balance_direction` | `SMALLINT` | | The side the cached balance stands on, coded as `postings.direction`. The two turnover columns below need none, because each column name carries its own side (ADR-0038). |
| `debit_total` | `NUMERIC(39,0)` / `BLOB` | | Gross debit over the same window, as a magnitude. Monotonic: nothing decrements a turnover. |
| `credit_total` | `NUMERIC(39,0)` / `BLOB` | | Gross credit over the same window, as a magnitude, and monotonic for the same reason. |
| `watermark` | `BIGINT` | | Commit-time watermark (unix millis) this snapshot covers. |

- **Primary key**: `id`.
- **Index**:
  `idx_balance_projection_closest (account, subaccount, asset, watermark, id)`.

### `_migrations`

The applied-migration ledger. Created in `migrate.rs` (not a `.sql` file); a
migration whose `name` is present is skipped, which makes `migrate()`
idempotent.

| Column | Type | Key | Purpose |
|---|---|---|---|
| `name` | `TEXT` | PK | The migration name (e.g. `011_native_amounts`). |

- **Primary key**: `name`.

## SQLite money functions

SQLite has no 128-bit integer, so an amount is a 16-byte `BLOB` and three
registered functions do the work the type system would otherwise do. They are
installed by `kuatia_storage_sql::install_drivers()`. A caller uses that in
place of `sqlx::any::install_default_drivers()`, and **must call it before it
connects a pool**. Registration goes through `sqlite3_auto_extension`, so a
connection that opened earlier does not have the functions. `migrate()` checks
for them on SQLite and returns `StoreError::Misconfigured`, rather than a bare
"no such function".

| Function | Signature | Purpose |
|---|---|---|
| `kuatia_i128_directed_sum` | `(BLOB, SMALLINT)` → `BLOB` (aggregate) | Exact directed sum of a magnitude column and the direction column beside it, which is the balance of an account. A credit folds with `i128::checked_add` and a debit with `checked_sub`, so no intermediate is ever `i128::MIN`. Raises on overflow, on an argument that is not a 16-byte amount, on a negative magnitude, and on a direction code the schema does not define; an empty group sums to zero, not `NULL`. The PostgreSQL equivalent is a `CASE` inside `SUM()`. |
| `kuatia_i128_sum` | `BLOB` → `BLOB` (aggregate) | Exact sum of one magnitude column, with no direction applied. Same folding and the same failures. No production path calls it, and it is how a client totals a magnitude column. |
| `kuatia_i128_abs` | `BLOB` → `BLOB` | The magnitude of a stored amount. Used by `020_magnitude_and_direction` to split a stored signed value. `i128::MIN` has no magnitude in range and fails rather than wrapping. |
| `kuatia_i128_from_text` | `TEXT` → `BLOB` | Decimal string to the stored encoding. Used by `011_native_amounts` to convert the old text columns. |
| `kuatia_i128_to_text` | `BLOB` → `TEXT` | The stored encoding back to a decimal string, for tooling built on this crate. |

The encoding is two's-complement big-endian with the sign bit flipped. So
SQLite's byte-wise `BLOB` comparison orders amounts numerically. `i128::MIN` is
all zeros, `0` is `0x80` and then zeros, and `i128::MAX` is all `0xFF`. It is
deliberately not the content-addressed hash encoding,
`Cent::to_canonical_bytes`, so nothing can confuse the two.

These functions live in the process that registers them, so a **plain `sqlite3`
CLI does not have them**, and it sees a blob. To read one by hand there, take
`hex(value)`, subtract `0x80` from the first byte, and read the result as a
128-bit big-endian two's-complement integer.

This is the one place where the schema is no longer legible without a tool. That
is the price of an amount column that the database can sum and order (ADR-0013).
