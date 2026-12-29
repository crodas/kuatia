# An amount carries its asset, and the ledger owns the asset registry

* Status: accepted (point 3 superseded by ADR-0018, the caller-supplied id superseded by ADR-0019)
* Authors: Cesar Rodas
* Date: 2026-12-02
* Targeted modules: `kuatia-money` (`Scale`, `Cent`), `kuatia-types` (`amount`,
  `asset`, `transfer`), `kuatia-core` (`posting_resolution`), `kuatia-storage`
  (`AssetStore`), `kuatia-storage-sql` (migration 014), `kuatia` (`ledger`),
  `kuatia-dashboard`
* Associated tickets/PRs: N/A

## Context and Problem Statement

A `Cent` is a signed integer of minor units and nothing else. It adds to and
compares with any other `Cent`. So a caller could sum two balances of two assets
from one ledger, and get a number denominated in nothing.

Inside the ledger that discipline held. Conservation buckets by
`.entry(posting.asset)`, and the resolve algorithm keys net debits on
`(from, asset)`. The conservation check catches a wrong fold. The leak was on
the way out. `Ledger::balance` returned a bare `Cent`, and `SubAccountBalance`
dropped the asset. So the mistake happened in the caller, after the ledger
answered, where no invariant could reach it.

The second half of the problem is precision. ADR-0004 put scale outside the
value, in a presentation-only parser named `Amount`. It also recorded the
consequence it accepted:

> the type system does not bind a `Cent` to its asset's decimal places, so
> callers must format/parse with the right `Amount` for the asset.

The ledger had no registry, so an `AssetId` was opaque. 100 of asset 1 could be
one dollar or a hundred of them. The only component that knew was the
application that formatted the value. The demo dashboard carried its own
hardcoded table of codes and decimals for exactly that reason.

## Decision Drivers

* The bug the library cannot catch is the one in the hands of the caller. So the
  fix has to be in what the caller gets.
* A decimal string that a person writes needs a scale to become minor units. The
  asset is the only honest source of that scale.
* The content address and the amount columns are frozen; a vocabulary change
  must not move either.
* The pure core stays IO-free and deterministic.
* `kuatia-money` is a leaf crate that cannot see an `AssetId`.

## Considered Options

#### Keep `Cent` everywhere and document the hazard

**Pros:**

* Good, because it costs nothing and breaks no caller.

**Cons:**

* Bad, because it is what ADR-0004 already chose, and the hazard it documented
  is the one that still happens.
* Bad, because a decimal string still has nowhere to learn its precision, so
  every application rebuilds the dashboard's table.

#### An amount that carries scale rather than an asset

`Amount { asset: AssetId, value: Cent, decimals: u8 }`, with the precision
copied in at construction.

**Pros:**

* Good, because it needs no registry and no shared ownership.

**Cons:**

* Bad, because it puts scale on the value, which contradicts the outcome of
  ADR-0004. It also duplicates registry state into every amount.
* Bad, because two amounts of one asset could disagree about its precision.

#### An amount that carries `Arc<Asset>`, with a registry in the ledger

**Pros:**

* Good, because the asset's own row answers both questions: what the amount is
  denominated in, and at what scale its written form parses.
* Good, because an amount cannot be built without a registered asset, so the
  invariant is structural rather than a validation step.
* Good, because it absorbs the application-level asset tables that exist only
  because the ledger had none.

**Cons:**

* Bad, because a balance read now depends on the registry. A read of an
  unregistered asset is an error, where it was a number before.
* Bad, because `Arc<Asset>` cannot ride through serde without a resolver, which
  bounds how far it can reach.

## Decision Outcome

Chosen option: **an amount that carries `Arc<Asset>`, with the registry in the
ledger**, bounded to the public API.

1. **`Asset`** is a registry row: `{ id, code, symbol, decimals }`, written once
   and never updated. Immutability is what makes the precision safe to rely on.
   An edit would reinterpret every amount already recorded against the asset.
   Immutability is also what makes the cache of the ledger sound. `AssetStore`
   adds `create_asset`, `get_assets` and `list_assets`; migration `014_assets`
   stores the row as JSON beside its id, like books.

2. **`Amount { asset: Arc<Asset>, magnitude: Cent, direction: Direction }`**
   lives in `kuatia-types` and not beside `Cent`, because `kuatia-money` has no
   dependency on the crate that defines `AssetId`. Conversion is the only way to build one, so no amount
   exists without an asset behind it. The tuple conversions follow one rule: an
   integer is minor units, a string is the written form at the asset's own
   scale. `(usd, 500)` and `(usd, "5.00")` are the same amount, and
   `(usd, "5.001")` fails rather than rounding.

3. **`Arc<Asset>` stops at the public API.** `Posting`, `NewPosting`,
   `Movement`, `BalanceProjection`, the pure core's `(account, asset)` map keys
   and every storage row keep `AssetId`. `NewPosting` is serde-JSON inside the
   stored `transfers.transfer` column, and serde cannot hydrate an `Arc` with no
   registry to reach. The `Ledger` hydrates on the way out instead. Nothing
   stored changes, `CANONICAL_VERSION` stays at 6, and no transfer id moves.

4. **The reads return amounts.** `balance`, `balance_exact` and `balance_as_of`
   return `Amount`, and `SubAccountBalance` carries one. `InsufficientFunds`
   gains its asset, so the two values in a shortfall name a quantity. A sum of
   two assets is `AmountError::AssetMismatch`, refused at the call site that
   tries it.

5. **The builder takes one amount per verb**, as `impl TryInto<Amount>`, and
   holds the first conversion failure until `build`. That keeps the chain
   fluent, and it makes `build` fallible. It also retires the mid-chain `Result`
   of `deposit`, which ADR-0015 left as the one verb that broke the flow.

6. **Commit refuses an unregistered asset.** Conservation puts every asset a
   transfer touches on the created side, so the created postings are the whole
   set to check. Validation itself pays nothing. It reads the authoritative live
   sum from the store, and an amount that reached it came from a registered
   asset already.

7. **The scale keeps its own name.** ADR-0004's `Amount` was a decimal-place
   count that parsed and formatted and was never stored. It is now `Scale`, and
   `ParseAmountError` is `ParseDecimalError`. ADR-0004 and ADR-0006 still say
   `Amount` and `ParseAmountError`, since an accepted record is not rewritten.
   This is where both renames live.

### Positive Consequences

* The read-side leak closes. A caller with two balances cannot add them unless
  they are the same asset.
* A written amount parses at the right precision, and the caller tracks nothing.
  That retires the negative consequence ADR-0004 accepted.
* The snapshot-plus-tail additions in the balance path and the hand-built FX
  envelopes still work unchanged, because both operate below the public surface.
* The asset table of the dashboard is gone, and with it the path that rendered
  raw minor units for an asset absent from it.

### Negative Consequences

* A balance read of an unregistered asset is an error. That is intended, since
  an unregistered asset has no precision to report at, but it means every test,
  example and seed registers its assets first.
* `build` is fallible for every caller, even one that passes a `Cent` that
  cannot fail. The blanket `From<Infallible>` lets those call sites write
  `(asset, cent)` with no ceremony, and the `Result` is still there.
* The commit path takes a registry lookup per distinct asset. Cached after the
  first, uncached on a miss.
* `Amount` is `Serialize` only. A rebuild of one needs the registry, so nothing
  deserializes it, and the issued figures of the dashboard change key from
  `issued` to `value`.

## Links

* Refines [ADR-0004](0004-monetary-representation-integer-minor-units.md), whose
  accepted negative consequence this retires, and renames the `Amount` it
  introduced.
* Follows [ADR-0015](0015-public-api-vocabulary.md): the public surface speaks
  the caller's vocabulary, and `deposit`'s mid-chain `Result` was the wart it
  left.
* Constrained by [ADR-0013](0013-native-money-columns.md) (the amount columns)
  and the canonical preimage order, both unchanged here.
* Conservation per asset: the signed-posting model.
