# Native money columns, and exact summation in the database

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-09-08
* Targeted modules: `kuatia-money`, `kuatia-storage`, `kuatia-storage-sql`
* Associated tickets/PRs: none

## Context and Problem Statement

[ADR-0006](0006-swappable-money-backing.md) made the `Cent` backing a
compile-time choice between `i64` and `i128`, and stored every amount as a
decimal `TEXT` column. That hid the width and avoided the fact that neither
backend has a native 128-bit integer. It also accepted a cost, recorded there:
"the database cannot order or range-filter on the amount."

That cost is now on the hot path. The in-transaction overdraft floor
(`commit.rs::live_balance`) fetched every live posting row for an
`(owner, asset)` pair. It parsed each decimal string and folded them in Rust,
inside the commit transaction. It did that once for each account that forbids
overdraft and that a transfer touches. `Ledger::compute_balance` did the same
through the `Store` trait. The schema could not index, order or aggregate an
amount at all.

Can the ledger store an amount in a form the database understands? Text
protected against two things, and neither must come back. One is a width that
leaks into the API. The other is money arithmetic that is inexact or that wraps.

## Decision Drivers

* An amount must survive a toggle of the `i128` cargo feature, with no
  migration. So the stored width cannot be the width of the backing.
* Summation must be exact and must fail loudly, never wrap and never round.
  Whatever does the addition, the guarantee has to match `Cent::checked_sum`.
* The `Cent` API must keep the backing width out of public signatures. The
  content-addressed hash preimage (`to_canonical_bytes`, frozen by
  `CANONICAL_VERSION`) must not change, because a change of the backing must not
  rehash the ledger.
* `sqlx::Any` is the whole SQL backend. Its value universe is
  Bool/Int/Real/Text/Blob, and it never exposes the driver handle below it.
* A row must stay auditable. Amounts are the one place where this record gives
  that up, deliberately: see the negative consequences.

## Considered Options

#### Option 1: Keep TEXT, and keep the sum in Rust

Change nothing.

**Pros:**

* Zero risk, zero new dependencies, no `unsafe`.

**Cons:**

* Bad, because the overdraft floor still sends one row per posting into the
  commit transaction, which is the cost that motivated this record.
* Bad, because no amount column can ever be indexed, ordered or range-filtered.
  That also blocks a later move of greedy largest-first posting selection
  (the signed-posting model, [ADR-0001](0001-intent-api-movements-vs-envelopes.md)) into
  SQL.

#### Option 2: Native columns, `sqlx::Any` kept, and casts at the dialect seam

`NUMERIC(39,0)` on PostgreSQL, a fixed 16-byte `BLOB` on SQLite. Amounts cross
the `Any` boundary as `String` (Postgres) or `Vec<u8>` (SQLite), and the SQL on
Postgres holds `CAST($n AS NUMERIC)` / `CAST(col AS TEXT)`. SQLite gets a
registered `kuatia_i128_sum` aggregate; Postgres uses plain `SUM()`.

**Pros:**

* Good, because storage, the index, the order and the aggregate are all native
  on both backends.
* Good, because both aggregates are exact: `NUMERIC` is arbitrary precision, and
  `kuatia_i128_sum` folds with `i128::checked_add` and raises on overflow.
* Good, because the whole divergence lands in the `Dialect` seam that is already
  there, and it does not spread through the query code.

**Cons:**

* Bad, because PostgreSQL money still travels as decimal text, so a read pays a
  numeric → text → parse round trip.
* Bad, because `AnyRow` converts the type of every column before any column is
  read, and it has no mapping for `NUMERIC`. So one forgotten cast fails the
  whole row, and `SELECT *` over a money table is no longer allowed.
* Bad, because SQLite function registration has to be process-global (see
  below), which brings a requirement on order and the first `unsafe` in the
  repository.

#### Option 3: Drop `sqlx::Any` for concrete `Pool<Sqlite>` / `Pool<Postgres>`

Write real `Type`/`Encode`/`Decode` impls per driver, so `Cent` binds as binary
`NUMERIC` on Postgres and as a blob on SQLite.

**Pros:**

* Good, because money is native end to end, with no casts and no text hop.
* Good, because `SqliteConnectOptions` can register the aggregate per
  connection, with no global state and no trap about order.
* Good, because `SELECT *` still works, and compile-time-checked queries become
  possible.

**Cons:**

* Bad, because every query in `account`/`posting`/`transfer`/`commit`/`event`/
  `book`/`projection` must be duplicated per backend, or made generic over a
  `Database` bound. The where-clauses of that bound fight "clarity over
  cleverness".
* Bad, because it is a rewrite of the storage crate for a change whose payload
  is three columns.

#### Option 4: Native columns, but implement `Type`/`Encode`/`Decode<Any>` for a `Cent` wrapper

Teach `Any` about `Cent` directly, rather than a hand-written bind of
`String`/`Vec<u8>` and a hand-written conversion.

**Pros:**

* Good, because call sites would read `.bind(cent)` and
  `row.try_get::<Cent, _>()`.

**Cons:**

* Bad, because `AnyValueKind` and `AnyArgumentBuffer` are not re-exported from
  the `sqlx` facade, and they are `#[doc(hidden)]` in `sqlx-core`. So this needs
  a direct dependency on a crate whose own description says "not for direct
  use".
* Bad, because it buys nothing: `AnyValueKind` has no numeric variant either, so
  the Postgres cast is still required.

## Decision Outcome

Chosen option: **Option 2**. It gets the whole payload, which is native storage,
exact in-database summation and orderable amounts. The diff stays inside the
`Dialect` seam, two `row` helpers and one new module. Option 3 is a rewrite of
the storage crate, and Option 4 buys nothing for a `#[doc(hidden)]` dependency.

Concretely:

* **The stored form is always 128 bits wide**, whatever `Backing` is. Postgres
  uses `NUMERIC(39,0)`, which is exactly the decimal width of `i128`. SQLite
  uses a 16-byte `BLOB`. A toggle of the `i128` feature needs no migration. A
  database written under `i128` fails loudly when it is read under `i64`, and it
  truncates nothing.
* **The SQLite encoding is offset-binary**: two's-complement big-endian with the
  sign bit flipped (`encode_storage_i128` in `kuatia-money`). SQLite compares
  blobs byte-wise, and all amounts are exactly 16 bytes. So unsigned
  lexicographic order *is* numeric order: `i128::MIN` is all zeros, `0` is
  `0x80 00…`, `i128::MAX` is all `0xFF`. `ORDER BY value` and `WHERE value > ?`
  are correct for free, which is what Postgres `NUMERIC` gives natively. Both
  backends gain the same capability, and neither diverges.
* **It is deliberately not the canonical hash encoding.** Two's-complement would
  have made `to_storage_bytes` byte-identical to `to_canonical_bytes`. A
  cross-use of the frozen hash preimage would then have worked silently, until
  someone touched either encoding. The flipped bit makes that mistake fail
  immediately.
* **SQLite gets three registered functions**: the `kuatia_i128_sum` aggregate,
  plus `kuatia_i128_from_text` and `kuatia_i128_to_text`. The aggregate folds
  with `i128::checked_add`. It raises on overflow, and on any argument that is
  not a 16-byte amount. It sums an empty group to zero rather than to `NULL`.
  The scalars do the conversion in migration 011, and they let a tool built on
  this crate read a column that is no longer human-readable.
* **Registration is process-global**, via `sqlite3_auto_extension`, because
  `sqlx::Any` never exposes the `sqlite3*` handle (`AnyConnection.backend` is
  private, so there is nothing to downcast). A caller uses
  `kuatia_storage_sql::install_drivers()` in place of
  `sqlx::any::install_default_drivers()`, before it connects a pool.
* **`PostingStore::live_balance` is a `Store` method**, so the authoritative
  balance read of the ledger goes through it too. The in-memory backend sums in
  Rust, as the conformance oracle.

### Positive Consequences

* The in-transaction overdraft floor is one aggregate row instead of one row per
  live posting, and so is `Ledger::compute_balance`.
* Amount columns can be ordered, compared and indexed on both backends. That
  retires the negative consequence ADR-0006 accepted, and it unblocks a move of
  posting selection into SQL.
* The conformance suite cross-checks the database's sum against
  `Cent::checked_sum` over the same rows on every backend, so the two paths
  cannot drift apart silently.

### Negative Consequences

* PostgreSQL amounts still travel as decimal text under `sqlx::Any`, so a read
  costs a numeric → text → parse hop. Only the storage is native, not the wire.
* Every Postgres `SELECT` that touches money must go through
  `Dialect::money_read`. A cast that is left out fails the entire row, and only
  the Postgres CI job catches it, never the default SQLite run. `SELECT *` over
  a money table is banned, so a column added to `postings` later is not picked
  up automatically.
* `install_drivers()` must run before the first connection is opened.
  `migrate()` probes for the functions on SQLite and returns
  `StoreError::Misconfigured` rather than a bare "no such function", and the
  requirement on order is still real.
* Registration affects every SQLite connection in the process, and that covers a
  connection an unrelated library opened. The function names are prefixed
  accordingly.
* A SQLite amount is no longer legible in a plain `sqlite3` CLI, which does not
  have `kuatia_i128_to_text` and shows a blob. To read one by hand there, take
  `hex(value)`, subtract `0x80` from the first byte, and read the result as a
  128-bit big-endian two's-complement integer. Identifier and payload columns
  are unaffected, and PostgreSQL `NUMERIC` stays fully legible.
* `kuatia-storage-sql` now depends directly on `libsqlite3-sys`, a
  `links = "sqlite3"` crate. Only one version can exist in the graph, so the pin
  must stay in step with whatever `sqlx-sqlite` depends on. A sqlx bump is now a
  deliberate event rather than a routine one.
* This introduces the first `unsafe` in the repository. It is confined to
  `crates/kuatia-storage-sql/src/sqlite_ext.rs`. There is one non-obvious hazard
  there. `sqlite3_aggregate_context` returns memory aligned for 8 bytes, and not
  the 16 an `i128` needs, so the accumulator holds raw bytes rather than an
  `i128` field.

## Links

* Supersedes the storage clause of [ADR-0006](0006-swappable-money-backing.md)
  ("Storage serializes to string"). It also retires the negative consequence
  that the database cannot order or range-filter on the amount. The
  `CentBacking` / cargo-feature decision itself stands.
* Amends [ADR-0004](0004-monetary-representation-integer-minor-units.md): the
  persisted form has now gone `BIGINT` → text → backend-native.
* Amends [ADR-0015](0015-atomic-storage-commit.md): the overdraft floor is still
  re-checked inside the commit transaction, but the sum is now one aggregate.
* Touches [ADR-0013](0013-cached-balance-projection.md)
  (`balance_projection.balance`) and
  the merged live-posting table (`live_postings.value`).
