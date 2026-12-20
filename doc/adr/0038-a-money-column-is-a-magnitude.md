# A money column is a magnitude, and a direction column names its side

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-19
* Targeted modules: `kuatia-storage-sql` (`migrations`, `migrate`, `dialect`,
  `row`, `tx`, `posting`, `projection`, `sqlite_ext`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

Every money column held the directed value, so its sign was the direction. A
reader of the schema had to know that convention, and two places restated it:
the selection predicate compared the column against zero, once per backend.

A cache point was worse. Its `balance` held a directed value while
`debit_total` and `credit_total` held a magnitude, and nothing in the schema
said which was which. ADR-0035 recorded the consequence:

> Writing a directed value into one of those turns it negative, and both sides
> are a `Cent`, so only the conformance fixture catches it.

[ADR-0035](0035-an-amount-carries-its-direction.md) removed the sign
convention from the type. This removes it from the schema.

## Decision Drivers

* Money arithmetic in the database must stay exact (ADR-0013). The grouped sum
  must still net a debit against a credit, and must still raise on an overflow.
* A stale SQL string is not checked when the crate compiles, so the schema has
  to catch one.
* The selection index must still be sought and not scanned.
* A migration must destroy no row.

## Considered Options

#### Keep the sign in the column and change the type alone

**Pros:**

* Good, because no migration, and the grouped sum stays a plain `SUM`.

**Cons:**

* Bad, because the decode rule survives as a rule, with a test to pin it.
* Bad, because the cache point keeps three money columns that do not mean the
  same thing.

#### A magnitude column and a direction column (chosen)

**Pros:**

* Good, because every money column means the same thing, and a `CHECK` says so.
* Good, because the selection predicate becomes an equality and the two sides of
  the book read the same order.

**Cons:**

* Bad, because the grouped sum has to apply the direction, which SQLite cannot
  do without a new aggregate.
* Bad, because it costs a per-dialect migration and a rebuilt index.

## Decision Outcome

Chosen option: **the second**, in migration 020 and migration 021.

`postings.value` and `live_postings.value` become `magnitude`, and
`balance_projection.balance` becomes `balance_magnitude`, each with a
`SMALLINT` direction column beside it. `0` is a debit and `1` is a credit, which
is the declaration order of `Direction`. A turnover column needs no direction,
because its own name carries the side and a turnover never falls.

### The column is renamed and not reused

This is the point of the migration, and not a tidy-up. A SQL string is not
checked when this crate compiles, so its column name is the only protection a
stale `SELECT` has. A renamed column fails when the statement prepares. A column
that kept its name while changing from a directed value to a magnitude would
prepare and return a number that is wrong only for a debit.

It is the same move ADR-0035 made on the `internals` seam, and for the same
reason it gave: without the rename, the old call and the new one look the same
in a diff.

### The split destroys no row

On PostgreSQL the column is signed `NUMERIC(39,0)`, so `ABS` and the comparison
against zero are native. The direction column is added nullable, backfilled,
then set `NOT NULL`. It never carries a default: a default of credit means an
`INSERT` that forgot the column writes a credit leg in silence.

On SQLite the column is the 16-byte sign-flipped order-preserving encoding, so a
negative row is one that sorts below the encoding of zero,
`X'80000000000000000000000000000000'`. That comparison is exact and not a trick:
the encoding keeps the order of the value, which `blob_order_matches_numeric_order`
pins (ADR-0013), so the byte comparison SQLite performs is the numeric one. The
magnitude needs `kuatia_i128_abs`, a scalar function registered beside the
others, the way migration 011 needed `kuatia_i128_from_text`. SQLite refuses a
`NOT NULL` column with no default, so each table is rebuilt.

The hex literal is pinned by a unit test against `encode_storage_i128(0)`. A
wrong digit would be wrong in the same way in the `CASE` and in the `CHECK`, so
the constraint proves nothing about it.

This converts the columns and not the envelope JSON in `transfers.transfer`,
which holds a leg. A row written before ADR-0035 fails to decode on a missing
field. That discard still governs such a database, and the migration destroys
nothing on the way.

### The grouped sum is the one directed value left

`Dialect::money_sum` takes the magnitude column and the direction column. On
PostgreSQL that is a `CASE` inside `SUM` over `NUMERIC`. On SQLite it is
`kuatia_i128_directed_sum`, a new aggregate of arity two that reuses the
accumulator and the final callback of `kuatia_i128_sum`. A debit subtracts
rather than negates, so no intermediate is ever `i128::MIN`, and a negative
magnitude fails the statement because such a row disagrees with its own
direction column.

`kuatia_i128_sum` stays. It has no production caller now, and it is the only way
to total a magnitude column.

### The direction code has four spellings, and one definition

`Dialect::direction_code` and `direction_from_code` are the definition. The
PostgreSQL `CASE` interpolates the constant, the SQLite step function reads the
conversion, and `row_to_direction` is the other side of it. A disagreement
between any two of them inverts every balance on that backend, with nothing to
say so.

Two guards, and one gap stated plainly:

* `migrate` asks SQLite for a debit of one and refuses to run unless it comes
  back as `-1`. That one statement names every money function, so a missing
  installation still fails when it prepares, and the value assertion turns a
  swapped code or a wrong arity into a `Misconfigured` error at migrate time.
* The conformance suite reads a debit leg and a debit balance back on both
  backends, which covers the Rust pair.
* Nothing cheap pins the PostgreSQL `CASE`. Only its own suite runs it.

### The read is simpler for it

The selection predicate was an operator and an order derived from the side:
`>= 0` with the index read descending for a credit, `< 0` with it read ascending
for a debit. It is one equality on the direction column and
`ORDER BY magnitude DESC` now, the same on both sides of the book.

Migration 021 rebuilds `idx_live_cover` as
`(owner, subaccount, asset, direction, magnitude DESC)`. The whole predicate is
an equality prefix, so the magnitude order comes out of the index and only the
two tie-break terms need a temporary B-tree. It is shared and not per-dialect,
because it names columns and no types. A test asserts that the read seeks the
index and does not scan the table, which was pinned in prose before and
checked by nothing.

### Positive Consequences

* `bind_money` becomes `bind_amount` and `bind_magnitude`. The pair is one call,
  so no site can bind a magnitude without its direction, bind the two the wrong
  way round, or bind `internals::signed` where a magnitude belongs. The choice of
  function is what says which kind a column is, where a comment said it before.
* A `CHECK` on every money column catches a directed value written into a
  magnitude, which was the named hazard of ADR-0035.
* A posting write and a posting read are no longer an identity mapping, and
  nothing claims they are.

### Negative Consequences

* A posting insert binds seven parameters a row instead of six, and every
  inserted leg is checked against two constraints on two tables. It costs
  nothing that can be measured: `sqlite/commit` is 1.017 ms here against
  1.020 ms on the commit before this work, on one machine, with the same quick
  sampling. The `fsync` dominates the figure, and the extra column, the
  constraints and the wider index all sit inside it. See
  [performance.md](../performance.md).
* Migration 020 leaves no cover index between itself and 021. A crash in that
  window leaves a slow read, and a rerun fixes it.
* Several migration tests hand-build a schema and list every migration but the
  one under test as applied. Each had to be told about 020 and 021, and a test
  that is not told fails loudly on a missing table rather than quietly.

## Links

* Follows [ADR-0035](0035-an-amount-carries-its-direction.md), which
  removed the sign convention from the type.
* Replaces the amount-column claim of
  [ADR-0035](0035-an-amount-carries-its-direction.md) and the cache-point hazard
  it recorded. That record stays as it is.
* Replaces the predicate of
  [ADR-0037](0037-a-selection-read-answers-a-covering-prefix.md), and the index
  that migration 019 added.
* Rests on the exact order of the money column from
  [ADR-0013](0013-native-money-columns.md).
