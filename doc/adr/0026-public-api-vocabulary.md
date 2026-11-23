# Let the public API speak the caller's vocabulary

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-11-22
* Targeted modules: `kuatia` (`ledger`, `inflight`, `workflow`),
  `kuatia-types` (`ids`, `transfer`), `kuatia-storage` (`store`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0025 finished removing the saga-era data model, which left the surface a caller actually touches as the last place still shaped by decisions that no longer hold. Four things in particular made the library read like its own internals:

`commit`, `commit_envelope`, `reverse`, the five inflight entry points and the multi-transfer runner all took the ledger as `&Arc<Self>`, so the first line of every program using the library wrapped one. No body touched the `Arc`: the commit path spawned work under the saga, and the spawning left with it.

`TransferBuilder` had `movement`, `movement_ref`, `pay` and `pay_ref` pushing the same `Movement`. ADR-0012 introduced the `_ref` pair to move "between specific subaccounts" while the plain spellings moved "between main accounts", but both take a full `AccountId` and `AccountId::new(id)` is `with_sub(id, 0)`, so the distinction had no referent.

The API said transfer while its types said envelope: `Receipt.transfer_id` was an `EnvelopeId`, `history()` returned `EnvelopeRecord`s, and `get_transfer` took an `&EnvelopeId`.

Four public methods answered "what is the balance" with nothing to tell a caller which to reach for, one of them (`append_cache_point`) being cache maintenance and two of them (`with_snapshot_interval`, `with_projection_grace_ms`) knobs no caller outside the tests had ever set.

## Decision Drivers

* Ceremony a caller cannot skip is worse than ceremony they opt into.
* One concept, one name. Two names for one thing cost every reader the work of learning they are the same.
* A name should say which of two similar operations a call site got.
* Removing a published name is cheap now and expensive after 0.4.0 ships.

## Considered Options

#### Leave the surface and document it better

Write the distinctions down instead of removing them.

**Pros:**

* Good, because nothing breaks for anyone.

**Cons:**

* Bad, because the `Arc` and the `_ref` pair have nothing true to document: one is unused, the other names a difference that does not exist.
* Bad, because documentation that exists to explain an avoidable choice is a cost paid on every read.

#### Rename `Envelope` to `Transfer` throughout, collapsing the pair

Make the resolved form and the intent share one word.

**Pros:**

* Good, because one word would cover the whole pipeline.

**Cons:**

* Bad, because the two are genuinely different: one is movements a caller wrote, the other is the postings to consume and create. Collapsing them would hide the resolve step that ADR-0005 deliberately exposes.

#### Collapse `balance` and `compute_balance` into one method

One way to ask for a balance.

**Cons:**

* Bad, because the whole of `tests/projection.rs` is a differential test between two independent derivations of the same number, and `compute_balance` is the oracle. With one method there is nothing left to compare against, and a dropped tail or an off-by-one in the fold stops being observable.
* Bad, because the commit path must read the authoritative sum to enforce the overdraft floor, never the cache (ADR-0019 item 6).

#### Fix the four separately, keeping every distinction that is real (chosen)

## Decision Outcome

Chosen option: remove what was unused or duplicated, rename what was misleading, and keep every distinction with something behind it.

* Every method takes `&self`. A caller who wants to share a ledger still wraps it in an `Arc`, which derefs; the signature no longer decides for them.
* `movement_ref` and `pay_ref` are gone. `movement` and `pay` both stay, the same call under two names, because an exchange commits two legs that are not payments and most callers are paying someone.
* `EnvelopeId` is `TransferId` and `EnvelopeRecord` is `TransferRecord`. `Envelope` and `EnvelopeBuilder` keep their names, so the everyday surface says transfer and the resolved interior that `resolve` and `commit_envelope` expose says envelope.
* `compute_balance` is `balance_exact`, beside `balance`. `append_cache_point` moves to a `Projection` handle from `Ledger::projection()`, and the two knobs become one `ProjectionConfig`.

### Positive Consequences

* The README example lost its first line, and none of the five examples mentions `Arc`.
* A call site says whether it took the cached read or the exact one.
* The rename changes nothing stored. `TransferId` is a newtype over `[u8; 32]` whose `ToBytes` is a byte passthrough, serde discards a newtype's struct name, the event dedup key hexes the inner bytes, and `TransferRecord` is decomposed into columns rather than serialized. No migration, and the schema already said transfer throughout.
* `Ledger::projection()` gives the as-of and rebuild reads on the roadmap somewhere to land.

### Negative Consequences

* Breaking on every one of the four counts for anyone already calling the library: the `_ref` methods, both type names, `compute_balance`, `append_cache_point` and the two knobs.
* `movement` and `pay` remain two names for one call, which is a deliberate exception to the rule this record argues for.
* The accepted ADRs still say `EnvelopeId` and `compute_balance`. A record is not edited to match later code, so the old spelling stays wherever it was written.

## Links

* Follows [ADR-0025](0025-one-live-set-no-reservations.md), which removed the data model these shapes served.
* Supersedes the `TransferBuilder` clause of [ADR-0012](0012-subaccounts.md): the `_ref` methods it introduced are gone, and subaccount movement needs no separate spelling.
* Keeps [ADR-0019](0019-cached-balance-projection.md) item 5 intact under a new name, and moves the maintenance call it describes onto `Ledger::projection()`.
* Leaves [ADR-0005](0005-intent-api-movements-vs-envelopes.md)'s intent/envelope split in place; only the id and record types stop borrowing the internal word.
