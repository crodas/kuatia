# Stored amounts, and a public surface that never names `Cent`

* Status: accepted (amended by ADR-0035)
* Authors: Cesar Rodas
* Date: 2026-12-02
* Targeted modules: `kuatia-money` (`Cent::minor_units`, the decimal parser),
  `kuatia-types` (`amount`, `posting`, `transfer`, `canonical`, `internals`),
  `kuatia-core` (`validate`, `posting_resolution`), `kuatia-storage`,
  `kuatia-storage-sql` (`row`, `posting`, `projection`), `kuatia`
  (`ledger`, `inflight`), `kuatia-dashboard`
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0017 gave the ledger an `Amount` and bounded it to the public API.
`Posting`, `NewPosting`, `Movement` and `BalanceProjection` kept an `AssetId`
beside a `Cent`, and the `Ledger` paired them on the way out. Two things were
wrong with that boundary.

The stored shape was still the shape the type had to retire. A reader of the
schema or the structs saw the pair. The conversion happened at one edge only.
The accessors that bridged the two (`Posting::value()`, `Amount::value()`)
handed the `Cent` straight back. Twenty-six public items still named `Cent` or
`AssetId`, and each one let a caller take an amount apart and recombine it
wrongly.

The reason ADR-0017 stopped was real. `NewPosting` is serde-JSON inside the
stored `transfers.transfer` column, and serde cannot rebuild an `Arc<Asset>`
because it has no registry to reach. So no structure with an `Amount` in it
could decode.

## Decision Drivers

* The bug class this work exists to remove is a value separated from its asset,
  so the stored form is where it matters most.
* The content address must not move. Every `TransferId` in every database
  depends on the preimage byte-for-byte.
* A read must not be able to fail *silently*; a loud failure is acceptable, a
  dropped row is not.
* The amount columns stay native integers, because the exact `SUM()` of ADR-0013
  and the indexes that order them are built on them.
* `Cent`'s width is a compile-time choice (ADR-0006) and must stay invisible to
  callers.

## Considered Options

#### Hydrate from the registry on every read

The store resolves each row's asset through `AssetStore` with a cache.

**Pros:**

* Good, because the stored bytes do not change at all.

**Cons:**

* Bad, because the store then makes domain decisions, against the dumb-storage
  line from the dumb-storage saga recovery and ADR-0012.
* Bad, because a row read becomes dependent on registry state, and the failure
  mode is a read that cannot answer.

#### Deserialize into an unresolved placeholder asset

`Amount` gains a `Deserialize` that yields an asset with `decimals: 0` until
something re-hydrates it.

**Pros:**

* Good, because it is nearly free.

**Cons:**

* Bad, because an amount that formats at the wrong scale is exactly the defect
  this line of work removes. A placeholder is that defect with a nicer name.

#### Store the asset definition with the amount

**Pros:**

* Good, because an amount decodes with no registry, no resolver and no failure
  mode.
* Good, because an append-only audit record becomes self-describing: a stored
  posting can be read with no other table.
* Good, because it needs nothing of the store, which still serves rows.

**Cons:**

* Bad, because the definition is repeated in every stored record.
* Bad, because the column tables cannot do this: an index and an exact sum need
  the integer and the id in their own columns.

## Decision Outcome

Chosen option: **store the asset definition with the amount**, and close the
public surface behind it.

1. **The serialized form of an `Amount` carries the whole asset**, and not its
   id. So `Amount: Deserialize` exists, and it cannot fail or come back at the
   wrong scale. That is what lets `Movement`, `Posting`, `NewPosting` and
   `BalanceProjection` each hold one amount.

2. **The content address does not carry it.** The preimage still writes the
   `u32` id of the asset and then the 16-byte value. So a code or a symbol
   written differently cannot re-identify a transfer, and `CANONICAL_VERSION`
   stays at 6. A golden vector taken before the refactor is asserted in the hash
   tests of `kuatia-core`, and it did not move.

3. **The column tables keep an integer beside an asset id** (ADR-0013 is
   unchanged). A posting read **left-joins** the registry to rebuild the amount,
   and the schema has no foreign key. An inner join, or an absent FK, silently
   drops a posting whose asset is absent. A left join fails the decode loudly
   and says so. The invariant is enforced where it belongs instead, at the
   commit, which resolves every asset a transfer moves value in. A foreign key
   in SQLite also needs a table rebuild and a per-connection pragma, so it would
   have been weaker than the check it replaced.

4. **`Cent` is not public.** No public signature in `kuatia-types`,
   `kuatia-core`, `kuatia-storage` or `kuatia` names it. An `Amount` offers
   `Display` at its asset's scale,
   `checked_add`/`checked_sub`/`checked_net`/`checked_net_sum` that refuse two
   assets, the predicates, and `minor_units() -> i128` for a caller that formats
   the value itself. `AssetId` stays public, because an asset must be nameable
   to be registered, looked up or allowed by a book.

5. **One seam, not an accessor.** The other crates still need the integer, for
   checked arithmetic and for a column bind, and they are separate crates. So
   `kuatia_types::internals` (doc(hidden)) holds the magnitude and the signed
   view of an amount, plus the money re-exports. One named place, greppable, rather than a public method
   that a caller would reasonably use.

6. **Conservation sums amounts.** The per-asset buckets in `validate_and_plan`
   add `Amount`s, so a bucket keyed wrongly fails the addition and nets no two
   assets. Posting selection still works in values, because it must put them in
   order and two assets have no answer for that.

### Positive Consequences

* A stored posting is self-describing. Its asset, its precision and its value
  travel together, which is what an append-only audit record must be.
* The bug that separates a value from its asset is gone from the storage layer,
  the intent layer and the API at once. The edge alone is no longer the fix.
* The dashboard formats from `minor_units()` and the asset's own decimals. Its
  last path to a wrong scale is gone, and so is its asset table.
* `--5` no longer parses as a positive five, which mattered once a string became
  a way to state a transfer amount.

### Negative Consequences

* Every stored record is larger by its asset definition, repeated per posting.
* An open inflight authorization cannot be confirmed across the upgrade: the leg
  table is CBOR inside a transfer's metadata and its shape moved.
* A database with postings in assets that are not registered fails those reads
  loudly until the assets are registered. That is the intended direction of the
  failure, and it makes registration the first step of an upgrade.
* `Amount` has no total order, so a comparison is explicit and same-asset only.

## Links

* Supersedes point 3 of [ADR-0017](0017-amount-carries-its-asset.md), which
  bounded `Arc<Asset>` to the public API; the rest of 0018 stands.
* Constrained by [ADR-0013](0013-native-money-columns.md) (native amount
  columns) and [ADR-0006](0006-swappable-money-backing.md) (the hidden backing
  width).
* Keeps the storage layer free of domain decisions, per
  [ADR-0012](0012-atomic-storage-commit.md).
* Conservation per asset: the signed-posting model.
