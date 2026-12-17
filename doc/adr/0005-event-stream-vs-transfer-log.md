# A derived event stream alongside the transfer log

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-06-29
* Targeted modules: `kuatia-storage` (`EventStore`, `LedgerEvent`), `kuatia` (`saga`, `ledger`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

The transfer log is the append-only source of truth for value (the signed-posting model). A
balance is the sum of the `Active` postings, and nothing else is authoritative.
An application must also *react* to the ledger. It updates a read model,
notifies a downstream service, or drives an outbox.

Not every event worth a reaction is a value transfer. The ledger also creates,
freezes, unfreezes and closes an account. A consumer that reads only the
transfer log misses those lifecycle events, and it must work out "what changed"
for itself. Does the ledger need a second log? What is authoritative in it, and
what are its delivery and idempotency semantics?

## Decision Drivers

* **Observability with no second derivation**: a consumer wants one ordered feed
  of "what happened," and not a diff of the transfer table.
* **Non-transfer events exist**: account create/freeze/unfreeze/close are
  meaningful occurrences that are not movements of value.
* **One source of truth**: value authority must stay with the transfer log
  (the signed-posting model). A notification feed must not become a second authority that
  competes with it.
* **Plays with saga recovery**: a committed transfer can be re-driven by
  recovery (the dumb-storage saga recovery). So the event emitted for it must
  not duplicate on replay.
* **Fits dumb storage, mostly**: append must be a simple primitive. Any
  deviation from "return a count" (the dumb-storage saga recovery) must be deliberate and justified.

## Considered Options

#### Option 1: No event log; consumers tail the transfer log

Derive all reactions from the append-only transfer records.

**Pros:**

* Good, because there is only one log to store and reason about.

**Cons:**

* Bad, because account lifecycle changes (freeze/close) are not transfers and
  have nowhere to appear, so a whole class of events is invisible.
* Bad, because every consumer must re-implement "tail and interpret transfers,"
  which couples it to transfer internals. There is also no uniform subscription
  point.

#### Option 2: Event log as the source of truth (full event sourcing)

Make an event stream authoritative and fold balances from events.

**Pros:**

* Good, because there is a single authoritative narrative and reactions are
  first class.

**Cons:**

* Bad, because it conflicts head-on with the signed-posting model. A balance would become a fold
  over events rather than a sum of `Active` postings. The UTXO posting model
  would drop to a projection of the event log.
* Bad, because it creates two ways to be "true" (postings vs. events) that must
  be kept consistent, exactly the divergence the signed-posting model set out to avoid.

#### Option 3: A secondary, derived append-only event stream (outbox-style)

Keep the transfer log authoritative. Add an `EventStore`:
`LedgerEvent { seq, timestamp, kind }` where `kind` is
`TransferCommitted { transfer_id }` or an account-lifecycle event. The store
assigns a monotonic `seq` and exposes `append_event` +
`get_events_since(after_seq, limit)`. `append_event` is **store-side
idempotent** on `event_dedup_key`. A replayable event (`TransferCommitted`,
which saga recovery re-drives) dedups on the transfer id and returns the `seq`
that is already there. An event with no natural identity (account lifecycle)
returns `None` and can recur.

The feed is *derived*: it observes what the authoritative writes already
decided.

**Pros:**

* Good, because value authority stays with the transfer log (the signed-posting model); the
  event stream is an observation feed, not a second source of truth.
* Good, because a lifecycle event that is not a transfer finally has a home. A
  consumer gets one ordered, tailable feed (`get_events_since`) and derives
  nothing from the transfers.
* Good, because dedup on the transfer id makes `TransferCommitted` survive the
  re-drive of saga recovery, and it emits no duplicate. At-least-once upstream
  becomes effectively-once for every event that carries a content identity.
* Good, because it is an outbox that the saga appends to as its last step. That
  keeps downstream delivery off the critical path of the commit.

**Cons:**

* Bad, because it is a second append-only log to persist, index by `seq`, and
  retain.
* Bad, because `append_event` deviates from the dumb-storage "return an
  affected-row count" rule (the dumb-storage saga recovery). The store assigns `seq` and does the
  dedup. Both are storage-native, and the key is content-based rather than a
  state-machine decision. A deliberate, narrow exception.
* Bad, because lifecycle events have no dedup key and **can duplicate** on retry
  or recovery. So a consumer must tolerate at-least-once for those.
* Bad, because `seq` orders events but is not a causal/transactional clock; it
  is an emission order, not a serialization of value state.

## Decision Outcome

Chosen option: **Option 3, a derived, append-only event stream alongside the
authoritative transfer log**, because it gives an application one uniform,
ordered feed. That feed holds the non-transfer lifecycle events too, and it
challenges nothing in the signed-posting model: the transfer log stays the only authority on
value.

`append_event` is idempotent on a content-based `event_dedup_key`, which is what
lets the saga emit it safely under a recovery re-drive. A keyless lifecycle
event can recur, and the model says so, because delivery is at-least-once. The
store-side `seq` assignment and dedup are a deliberate, narrow exception to dumb
storage (the dumb-storage saga recovery). Both are intrinsic storage concerns rather than domain
decisions, which is the justification.

### Positive Consequences

* One subscription point (`get_events_since`) for read models, outboxes and
  notifications; consumers no longer reverse-engineer the transfer table.
* `TransferCommitted` is effectively-once because of the transfer-id dedup. That
  matches the idempotent re-drive of the saga (the dumb-storage saga recovery) and the
  content-addressed transfers.
* Balances remain a pure projection of `Active` postings. The event stream adds
  no second authority.

### Negative Consequences

* A second append-only log to store and retain. No policy for the deletion of
  old rows exists yet, and that is a candidate for a future ADR beside posting
  and log retention.
* `append_event` is a documented exception to the storage contract that returns
  a count.
* An account-lifecycle event can arrive more than once, so a consumer must be
  idempotent. `seq` is emission order and not a causal clock.

## Links

* Subordinate to the signed-posting model (transfer log
  is the source of truth; events are derived).
* Idempotent emission under recovery:
  the dumb-storage saga recovery; the `append_event` exception
  is scoped against that ADR's dumb-storage contract.
* Dedup key shares the content-identity logic behind reversal idempotency
  ([ADR-0002](0002-reversal-via-compensating-transfers.md)).
* Background: `crates/kuatia-storage/src/events.rs` (`LedgerEvent`,
  `event_dedup_key`, `EventStore`).
