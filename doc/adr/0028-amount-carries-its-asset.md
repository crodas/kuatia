# An amount carries its asset, and the ledger owns the asset registry

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-02
* Targeted modules: `kuatia-money` (`Scale`, `Cent`), `kuatia-types` (`amount`,
  `asset`, `transfer`), `kuatia-core` (`posting_resolution`), `kuatia-storage`
  (`AssetStore`), `kuatia-storage-sql` (migration 014), `kuatia` (`ledger`),
  `kuatia-dashboard`
* Associated tickets/PRs: N/A

## Context and Problem Statement

A `Cent` is a signed integer of minor units and nothing else. It adds to and compares with any other `Cent`, so two balances read from one ledger in two assets could be summed into a number denominated in nothing. Inside the ledger that discipline held: conservation buckets by `.entry(posting.asset)`, the resolve algorithm keys net debits on `(from, asset)`, and a wrong fold is caught by the conservation check. The leak was on the way out. `Ledger::balance` returned a bare `Cent` and `SubAccountBalance` dropped the asset entirely, so the mistake happened in the caller, after the ledger had answered, where no invariant could reach it.

The second half of the problem is precision. ADR-0009 put scale outside the value, in a presentation-only parser named `Amount`, and recorded the consequence it accepted: "the type system does not bind a `Cent` to its asset's decimal places, so callers must format/parse with the right `Amount` for the asset." With no registry in the ledger, an `AssetId` was opaque: 100 of asset 1 could be a dollar or a hundred of them, and the only thing that knew was whichever application was formatting. The demo dashboard carried its own hardcoded table of codes and decimals for exactly that reason.

## Decision Drivers

* The bug the library cannot catch is the one in the caller's hands, so the fix has to be in what the caller is handed.
* A decimal string a person writes needs a scale to become minor units, and the asset is the only honest place for that scale to come from.
* The content address and the amount columns are frozen; a vocabulary change must not move either.
* The pure core stays IO-free and deterministic.
* `kuatia-money` is a leaf crate that cannot see an `AssetId`.

## Considered Options

#### Keep `Cent` everywhere and document the hazard

**Pros:**

* Good, because it costs nothing and breaks no caller.

**Cons:**

* Bad, because it is what ADR-0009 already chose, and the hazard it documented is the one that keeps biting.
* Bad, because a decimal string still has nowhere to learn its precision, so every application rebuilds the dashboard's table.

#### An amount that carries scale rather than an asset

`Amount { asset: AssetId, value: Cent, decimals: u8 }`, with the precision copied in at construction.

**Pros:**

* Good, because it needs no registry and no shared ownership.

**Cons:**

* Bad, because it contradicts ADR-0009's outcome by putting scale on the value, and duplicates registry state into every amount in the process.
* Bad, because two amounts of one asset could disagree about its precision.

#### An amount carrying `Arc<Asset>`, with a registry in the ledger

**Pros:**

* Good, because the asset's own row answers both questions: what the amount is denominated in, and at what scale its written form parses.
* Good, because an amount cannot be built without a registered asset, so the invariant is structural rather than a validation step.
* Good, because it absorbs the application-level asset tables that exist only because the ledger had none.

**Cons:**

* Bad, because a balance read now depends on the registry, so reading an unregistered asset is an error where it used to be a number.
* Bad, because `Arc<Asset>` cannot ride through serde without a resolver, which bounds how far it can reach.

## Decision Outcome

Chosen option: **an amount carrying `Arc<Asset>`, with the registry in the ledger**, bounded to the public API.

1. **`Asset`** is a registry row: `{ id, code, symbol, decimals }`, written once and never updated. Immutability is what makes the precision safe to rely on, since editing it would reinterpret every amount already recorded against the asset, and is also what makes the ledger's cache sound. `AssetStore` adds `create_asset`, `get_asset` and `list_assets`; migration `014_assets` stores the row as JSON beside its id, like books.

2. **`Amount { asset: Arc<Asset>, value: Cent }`** lives in `kuatia-types`, not beside `Cent`, because `kuatia-money` has no dependency on the crate that defines `AssetId`. Conversion is the only way to build one, so no amount exists without an asset behind it. The tuple conversions follow one rule: an integer is minor units, a string is the written form at the asset's own scale. `(usd, 500)` and `(usd, "5.00")` are the same amount, and `(usd, "5.001")` fails rather than rounding.

3. **`Arc<Asset>` stops at the public API.** `Posting`, `NewPosting`, `Movement`, `BalanceProjection`, the pure core's `(account, asset)` map keys and every storage row keep `AssetId`. `NewPosting` is serde-JSON inside the stored `transfers.transfer` column, and serde cannot hydrate an `Arc` without a registry to reach; the `Ledger` hydrates on the way out instead. Nothing stored changes, `CANONICAL_VERSION` stays at 6, and no transfer id moves.

4. **The reads return amounts.** `balance`, `balance_exact` and `balance_as_of` return `Amount`, and `SubAccountBalance` carries one. `InsufficientFunds` gains its asset, so the two values in a shortfall name a quantity. Adding two assets is `AmountError::AssetMismatch`, refused at the call site that tries it.

5. **The builder takes one amount per verb**, as `impl TryInto<Amount>`, and holds the first conversion failure until `build`. That keeps the chain fluent while making `build` fallible, which also retires `deposit`'s mid-chain `Result` (ADR-0026 left it as the one verb that broke the flow).

6. **Commit refuses an unregistered asset.** Conservation puts every asset a transfer touches on the created side, so the created postings are the whole set to check. Validation itself pays nothing: it reads the authoritative live sum from the store, and an amount that reached it was built from a registered asset already.

7. **The scale keeps its own name.** ADR-0009's `Amount` was a decimal-place count that parsed and formatted and was never stored. It is now `Scale`, and `ParseAmountError` is `ParseDecimalError`. ADR-0009 and ADR-0011 still say `Amount`, since an accepted record is not rewritten; this is where the rename lives.

### Positive Consequences

* The read-side leak closes: a caller holding two balances cannot add them unless they are the same asset.
* A written amount parses at the right precision without the caller tracking it, which retires the negative consequence ADR-0009 accepted.
* The snapshot-plus-tail additions in the balance path and the hand-built FX envelopes keep working unchanged, since both operate below the public surface.
* The dashboard's own asset table is gone, and with it the path that rendered raw minor units for an asset missing from it.

### Negative Consequences

* A balance read of an unregistered asset is an error. That is intended, since an unregistered asset has no precision to report at, but it means every test, example and seed registers its assets first.
* `build` is fallible for every caller, including ones passing a `Cent` that cannot fail. The blanket `From<Infallible>` keeps those call sites writing `(asset, cent)` with no ceremony, but the `Result` is still there.
* The commit path takes a registry lookup per distinct asset. Cached after the first, uncached on a miss.
* `Amount` is `Serialize` only. Rebuilding one needs the registry, so nothing deserializes it, and the dashboard's issued figures change key from `issued` to `value`.

## Links

* Refines [ADR-0009](0009-monetary-representation-integer-minor-units.md), whose accepted negative consequence this retires, and renames the `Amount` it introduced.
* Follows [ADR-0026](0026-public-api-vocabulary.md): the public surface speaks the caller's vocabulary, and `deposit`'s mid-chain `Result` was the wart it left.
* Constrained by [ADR-0024](0024-native-money-columns.md) (the amount columns) and the canonical preimage order, both unchanged here.
* Conservation per asset: [ADR-0001](0001-modified-utxo-signed-postings.md).
