# Modified UTXO: value as signed postings, not mutable balances

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-06-29
* Targeted modules: `kuatia-types`, `kuatia-core`, `kuatia-storage`
* Associated tickets/PRs: N/A

## Context and Problem Statement

A ledger must record value movements. The result must be auditable, must support
many assets, must behave well under concurrency, and must represent an overdraft
or a credit line. So how does a ledger hold value at rest?

The naive answer is a mutable balance field per `(account, asset)`. That answer
throws away history. It also turns every account into a hot row that writers
contend on. We want double-entry *safety*, `Σ debits = Σ credits`, and we do not
want the brittleness of a total that the ledger updates in place.

## Decision Drivers

* **Auditability**: a replay of the recorded events must reconstruct the full
  financial state. No mutable total asks a reader to trust it.
* **Multi-asset**: one model for many assets, not a balance column per asset.
* **Concurrency**: avoid a single hot balance row that serializes all activity
  on an account.
* **Conservation as a structural property**: make "nothing is created or
  destroyed" a checkable invariant rather than a convention.
* **Overdraft and credit**: represent a negative position naturally, with an
  account policy as its bound.
* **Embeddability**: pure, deterministic core logic with no database arithmetic.

## Considered Options

#### Option 1: Mutable balance fields per `(account, asset)`

A row holds the current balance. Each transfer reads it, mutates it and writes
it back.

**Pros:**

* Good, because a balance read is O(1). It reads one column.
* Good, because it is the most familiar model.

**Cons:**

* Bad, because the model loses history. You cannot audit how a balance arrived
  at its value, unless a separate journal that you trust on its own records it.
* Bad, because the balance row is a concurrency hot spot. Every transfer on an
  account contends on it.
* Bad, because conservation is a convention that application code enforces. The
  data does not hold it as a property.

#### Option 2: Classic (Bitcoin-style) UTXO, non-negative outputs

The model holds value as immutable outputs. A transfer consumes them and creates
them. An output cannot be negative.

**Pros:**

* Good, because it is auditable, through the history of what it consumed and
  created, and it avoids a hot row.
* Good, because the model expresses conservation naturally, as
  `sum in == sum out`.

**Cons:**

* Bad, because a non-negative output cannot represent an overdraft or a credit
  line.
* Bad, because the Bitcoin model carries script and lock machinery that an
  accounting ledger does not need.

#### Option 3: Signed postings ("modified UTXO")

The model holds value as **signed postings**. A posting is an immutable, signed
amount of one asset, and one account owns it. It has a lifecycle:
`Active → PendingInactive → Inactive`. A transfer **consumes** postings and
**creates** postings. A posting can be **negative**, which is an "offset
position", and that represents an overdraft.

**Pros:**

* Good, because it keeps the full history. A replay of the transfer log audits
  it. A balance is a *projection* over the `Active` postings, and the ledger
  never stores one.
* Good, because the model enforces conservation directly. Every committed
  transfer satisfies `sum(consumed) == sum(created)` per asset, through
  `validate_and_plan` and `ConservationViolation`.
* Good, because it is multi-asset by construction, since a posting names its
  asset.
* Good, because there is no hot balance row. Two postings of one account can
  move on their own, which allows UTXO-style concurrency and a later sharding.
* Good, because an overdraft is only a negative posting, and an account policy
  bounds it: `NoOverdraft`, `CappedOverdraft { floor }`, `UncappedOverdraft`,
  and so on.

**Cons:**

* Bad, because the ledger computes a balance as a sum over the `Active` postings
  and does not read one. That is a read cost the store must carry efficiently.
* Bad, because the word *posting* is a noun here, a value fragment, and it
  collides with the accounting verb "to post". The documents record that source
  of confusion.
* Bad, because a spend needs **posting selection**, and it must make change, by
  greedy largest-first. A mutable-balance model needs neither.

## Decision Outcome

Chosen option: **Option 3, signed postings ("modified UTXO")**. It is the only
option that delivers auditability, a concurrency model with no hot row, and
natural overdraft. It also makes per-asset conservation a structural, checkable
invariant.

The "modification" over classic UTXO is exactly this: a posting can be negative,
which is an offset position, and there is no script layer.

### Positive Consequences

* The transfer log, a `TransferStore` of `EnvelopeRecord`s, is the append-only
  source of truth. A balance is derived, so it cannot diverge quietly.
* The pure core enforces double-entry safety, and golden vectors can test it,
  apart from any storage backend.
* The posting lifecycle, `Active`, `PendingInactive` and `Inactive`, gives the
  saga a place to reserve inputs with no mutation of a balance. See ADR-0002 and
  ADR-0003.

### Negative Consequences

* A balance query sums over the `Active` postings. The store indexes
  `(owner, asset, status)` to keep that cheap. Rust does all of that arithmetic
  with checked operations, and SQL does none of it.
* The spend path needs posting selection, and it must make change.
* A reader must learn the terminology. See
  [accounting-mapping.md](../accounting-mapping.md) for the mapping from
  classical accounting onto Kuatia, and for the noun and verb caveat.

## Links

* Refined by [ADR-0002](0002-saga-commit-pipeline.md), which says how the ledger
  commits a posting, and by [ADR-0003](0003-dumb-storage-saga-recovery.md),
  which gives the storage and commit contract.
* Background: [accounting-mapping.md](../accounting-mapping.md),
  [glossary.md](../glossary.md), [accounts.md](../accounts.md).
