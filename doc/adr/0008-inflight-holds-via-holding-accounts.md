# Inflight holds via per-destination holding accounts

> Revised by [ADR-0007](0007-subaccounts.md). A hold is now a **subaccount** of
> its destination, and not a standalone account. The "one open inflight per
> account" rule is dropped, because a destination hosts many concurrent
> inflights, one per distinct trade. The rest of this record still holds.

* Status: accepted (hold subaccount constrained by ADR-0009, settlement refined by ADR-0032)
* Authors: Cesar Rodas
* Date: 2026-07-03
* Targeted modules: `kuatia` (`ledger`, `inflight`), `kuatia-types`
* Associated tickets/PRs: N/A

## Context and Problem Statement

A caller needs to reserve funds for a trade, and to settle it later. The caller
authorizes the whole trade now, then confirms it (in full or in parts) or voids
it. This is the authorization/capture pattern, applied to a multi-leg trade
rather than a single payment. A confirmed trade like

```
A -> B   -> 100 EUR
B -> A   -> 0.1 BTC
A -> fee -> 0.0001 BTC
B -> fee -> 1 EUR
```

must be expressible in an inflight form, where the funds leave the payers now
and are parked until each leg is confirmed or returned.

The tension is with the core model of the ledger. Kuatia is append-only and
UTXO-style. Value is signed postings that move between accounts, a balance is
derived and never stored, and there is no mutable state to update in place.

The only reservation concept today is the transient `PendingInactive` posting
status, stamped with a `ReservationId`. That is a short-lived concurrency
primitive owned by a single in-flight saga, and not a durable hold that a user
sees. Recovery (`Ledger::recover`) treats any `PendingInactive` posting as a
saga to complete or release, and a hold can stay open far longer than a saga.

One more constraint: this must use the storage that exists. No new `Store`
sub-trait and no migration. The accounts table and the transactions table have
to carry everything.

How does the ledger represent a durable, partially-confirmable, multi-leg
reservation? It must add no mutable state, no parallel recovery mechanism, no
new store, and no domain logic in the storage layer.

## Decision Drivers

* **Append-only**: a hold must be a durable fact recorded in the ledger, not a
  lock held in memory or a transient status.
* **Reuse the commit path**: authorize, confirm and void must ride the
  content-addressed, idempotent, crash-safe `commit_envelope` path that exists.
  Not a second bespoke mechanism.
* **No mutable balance / derive, don't store**: the amount still held must be a
  derived balance, not a counter decremented on each confirmation.
* **The storage that exists, and nothing more**: state lives in the accounts and
  transactions tables. No new store, no migration, no arithmetic pushed into
  SQL.
* **Self-describing via metadata**: the metadata of the holding accounts and the
  transfers carries the inflight facts. Those are the transaction id, the leg
  table, the role of each transfer and the funder per leg. So a reader takes the
  lifecycle from recorded fields, and infers nothing from movement direction.
* **Safety by construction**: no double-spend, and no confirm of more than the
  authorized amount. The invariants that exist enforce both, and no new guard
  does.
* **Auditability and simplicity**: a reader must be able to read the full
  history of a request from the ledger. The feature must also add the least
  surface it can.

## Considered Options

#### Option 1: Promote the transient `PendingInactive` reservation to a durable hold

Keep the payers' postings in place and hold them as `PendingInactive` for the
whole authorization window. Available balance already excludes
`PendingInactive`, so the funds would look reserved.

**Pros:**

* Good, because it reuses the reservation stamp that exists, and moves no funds.
* Good, because the available-vs-ledger balance split already models "reserved
  but not spent."

**Cons:**

* Bad, because it breaks recovery. `recover()` treats every `PendingInactive`
  posting as an in-flight saga to roll forward or release. So the first startup
  recovery pass tears a durable hold down, or drives it twice.
* Bad, because a reservation is all-or-nothing on a whole posting. Partial
  confirmation has no representation, and there is nowhere to keep the change
  from a partial confirmation.
* Bad, because it conflates a short-lived concurrency primitive with a
  long-lived business state, and pins postings under a saga-owned lock for an
  unbounded time.

#### Option 2: Add a new posting state (`Held`) for reserved funds

Introduce a fourth posting status. It keeps funds attached to the payer, and
marks them reserved for a specific request. A new primitive splits a held
posting on a partial confirmation.

**Pros:**

* Good, because the reservation is explicit and the funds visibly stay on the
  payer.

**Cons:**

* Bad, because a new state touches every layer: the balance rule, validation,
  the store trait and both backends, recovery, and the whole conformance suite.
* Bad, because partial confirmation forces a primitive that splits a posting,
  which is new domain logic pushed back toward the store.
* Bad, because it grows a special case into a model whose whole point is that
  value is postings that move between accounts. Larger surface, higher risk.

#### Option 3: Rewrite each destination to a per-destination holding account (chosen)

Model an inflight transaction as the ordinary trade with every destination `to`
rewritten to a fresh holding account created for that destination:

```
A -> B.inflight   -> 100 EUR
B -> A.inflight   -> 0.1 BTC
A -> fee.inflight -> 0.0001 BTC
B -> fee.inflight -> 1 EUR
```

A commit of that rewritten transfer is the authorize step. One atomic commit
moves the funds out of A and B into the holding accounts, and it conserves
value. That commit is stored in the transactions table like any other, and its
content-addressed `TransferId` is the inflight handle.

The metadata carries the record across every artifact. The metadata of the
authorize transfer declares its role and the full leg table
`[(destination, hold, funder, asset, amount)]`. The metadata of each holding
account records its role and its destination. The metadata of each later confirm
or void transfer records its role, the inflight handle, and the leg it settles.
So the metadata is the record of what is held and for whom. It is
content-addressed into the id of each transfer, which makes it tamper-evident.

A hold is keyed by destination, so `fee.inflight` legitimately holds two assets
funded by two different accounts.

The lifecycle operations are ordinary commits, each driven from the leg table in
the authorize transfer's metadata:

* **Confirm all (no amount)**: for each leg, sweep the holding account's balance
  to its destination. The net effect equals the original confirmed trade.
* **Partial confirm**: commit `X.inflight -> X` for a slice. The remainder stays
  held.
* **Void**: for each leg, return what the holding account still holds to the
  funder named in the leg table.

A hold closes when its balance reaches zero; the transaction is terminal when
all its holds are closed. A reader takes a confirm or a void from the
transactions table. The settling transfer of the leg goes to the destination on
a confirm, and to the funder on a void.

Each hold is a **subaccount** of its destination, keyed by a value derived from
the submitted trade. The key is trade-specific, so a destination hosts **many
concurrent inflights at once**, one per distinct trade, each isolated in its own
subaccount. A second authorize of the identical trade collides with the holds
that trade already has, and the ledger rejects it. Different trades to the same
destination run side by side.

**Pros:**

* Good, because it adds no posting state, no saga phase, no new store, and no
  migration. Every operation is a `commit` that exists, so it inherits
  idempotency, the content address and crash recovery unchanged.
* Good, because the amount still held is the holding account's balance, a
  derived value. Nothing mutable is stored or decremented.
* Good, because partial confirmation is just another transfer, with change
  handled by the normal resolve step.
* Good, because over-confirmation is impossible by construction. The holding
  account forbids an overdraft, so a confirmation of more than its balance fails
  validation. The sum of the confirmations can never exceed the authorized
  amount.
* Good, because concurrent confirmations serialize on the shared holding
  posting, through the reservation protocol. So double-spend safety and the
  over-confirm bound hold under contention, with no new lock.
* Good, because a void reads the funder from the stored authorize transfer. It
  needs no change to `resolve()`, and it does not depend on posting provenance.
* Good, because the request's entire history is the holds and the transactions
  that touch them: the authorize, each confirmation, and the void.

**Cons:**

* Bad, because it creates one holding account per destination per request. A
  close of a terminal hold takes it out of the working set, which mitigates
  that. Accounts are cheap, snowflake-keyed rows.
* Bad, because a single `(hold, asset)` co-funded by two payers cannot cleanly
  split a partly confirmed remainder back to each funder on a void. Out of
  scope, documented. Each `(destination, asset)` is expected to have a single
  funder, as in the example.
* Bad, because a void returns funds to the original payer, so that account must
  still be open to receive them.

## Decision Outcome

Chosen option: **Option 3, per-destination holding accounts, backed by the
storage that exists**. It is the only option that expresses a durable,
partially-confirmable, multi-leg hold purely as ledger primitives that already
exist, with no new store. It adds no mutable state and reuses the commit and
recovery path whole. It takes double-spend and over-confirm safety from
invariants the ledger already enforces. Concretely:

* **Authorize rewrites destinations.** For an inflight transaction, each
  movement `from -> to` becomes `from -> hold(to)`, where `hold(to)` is a fresh
  overdraft-forbidding account flagged `INFLIGHT` whose metadata records its
  destination. The rewritten transfer is committed normally with the leg table
  in its metadata, and its content-addressed `TransferId` becomes the inflight
  handle.
* **Metadata is the record.** Confirm and void load the authorize transfer with
  `get_transfer` / `get_transfers_for_account`. They read the leg table and the
  funders straight from its metadata, and they reconstruct nothing from movement
  directions. No side record and no new store. Each hold is a subaccount of its
  destination and shares its base id. So `get_transfers_for_account` on the base
  id of the destination surfaces its open holds with no side index.
* **Confirm and void are ordinary transfers, tagged in metadata.** Confirm-all
  commits `hold -> destination` for the balance of each leg. A partial confirm
  commits `hold -> destination` for a slice. A void commits `hold -> funder` per
  leg, with the funder taken from the leg table. Each settling transfer carries
  its role (`confirm` or `void`), the inflight handle, and the leg it settles in
  metadata. All go through `commit`, so all are idempotent and crash-safe.

  Confirm accepts a batch of legs to settle in one call. A leg takes the same
  `(from, to, asset, amount)` shape as `TransferBuilder::pay`, with `from` the
  funder and `to` the destination. The movements settle in order, each in its
  own commit, so a batch is not atomic.
* **State is derived.** The amount held on a leg is `balance(hold, asset)`. The
  authorized amount is the leg's amount in the metadata leg table. Confirmed is
  authorized minus held. Whether a leg was confirmed or voided is read from the
  role tag on its settling transfer, not inferred from where the funds went.
* **The end of a transaction closes the holds.** When a hold balance reaches zero, close it
  (legal, since it then has zero active postings). The inflight transaction is
  done when all its holds are closed.

A void reads the funder from the leg table in metadata, and not from posting
provenance. So `resolve()` is left unchanged, and the change posting keeps its
current `payer: None`.

### Inflight metadata schema

The payload is a single CBOR-encoded tagged enum, stored under one `inflight`
key in the `Metadata` map that exists (`BTreeMap<String, Vec<u8>>`), through
`ciborium`. This supersedes the earlier per-key big-endian byte layout: one
typed value instead of hand-packed fields.

```rust
enum InflightMeta {
    Authorize { legs: Vec<InflightLeg> }, // on the authorize transfer
    Hold { destination: AccountId, expires_at: Option<i64> }, // each holding account
    Confirm { tx: TransferId, destination: AccountId }, // on a confirm transfer
    Void { tx: TransferId, destination: AccountId },    // on a void transfer
}
```

Each `InflightLeg` is `{ destination, hold, funder, asset, amount }`. The
inflight handle is the authorize transfer's content-addressed `TransferId`; the
`tx` field on a settling transfer back-references it.

A scan of the `INFLIGHT`-flagged, not-closed accounts finds the open holds, and
a read of their `Hold` metadata names them. The flag is the marker, because
metadata is carried and not queried. Everything semantic (leg table, funders,
per-transfer role) is read from the enum. Metadata is hashed as opaque bytes
into each transfer id, so the payload is tamper-evident. `ciborium` is
deterministic for a fixed value.

### Positive Consequences

* The feature is a thin layer over `commit`, `create_account`, `get_transfer`,
  `balance`, and `close`. Crash recovery, idempotency, and conservation come for
  free, and no storage schema changes.
* The over-confirm bound and double-spend safety are structural: they follow
  from the overdraft bound on the holding account, with no request-specific
  checks.
* The audit trail is self-describing: a request's holds and the transactions
  that touch them fully reconstruct what was authorized, confirmed, and
  returned.

### Negative Consequences

* One holding subaccount per destination per request. Terminal holds are closed
  to bound the open working set, but the accounts table still grows with history
  (as postings and transfers already do).
* A single `(hold, asset)` co-funded by two payers has an ambiguous
  partially-confirmed remainder on void; out of scope, documented.
* A void depends on the payer account, and that account must stay open. A policy
  for a hold that outlives its payer is out of scope here.

## Links

* Builds on the signed-posting model (signed postings)
  and the dumb-storage saga recovery (dumb storage, saga
  recovery). Reuses the `commit_envelope` path unchanged, and adds no new
  store.
* Background: [architecture.md](../architecture.md) (commit pipeline, posting
  lifecycle, resolve and change outputs), [accounts.md](../accounts.md)
  (policies, account lifecycle).
* Usage and API to be documented in `doc/inflight.md`.
