# Let the public API speak the caller's vocabulary

* Status: accepted (`TransferBuilder` clause superseded by ADR-0022)
* Authors: Cesar Rodas
* Date: 2026-11-22
* Targeted modules: `kuatia` (`ledger`, `inflight`, `workflow`),
  `kuatia-types` (`ids`, `transfer`), `kuatia-storage` (`store`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

ADR-0014 finished the removal of the data model from the saga era. That left the
surface a caller touches as the last place which decisions that no longer hold
had shaped. Four things in particular made the library read like its own
internals:

`commit`, `commit_envelope`, `reverse`, the five inflight entry points and the
multi-transfer runner all took the ledger as `&Arc<Self>`. So the first line of
every program that used the library wrapped one.

No method body touched the `Arc`. The commit path had spawned work under the
saga, and that spawn left with the saga.

`TransferBuilder` had `movement`, `movement_ref`, `pay` and `pay_ref`, and all
four pushed the same `Movement`. ADR-0007 added the `_ref` pair to move between
specific subaccounts, while the plain names moved between main accounts.

But both take a full `AccountId`, and `AccountId::new(id)` is `with_sub(id, 0)`.
So that distinction pointed at nothing.

The API said transfer and its types said envelope. `Receipt.transfer_id` was an
`EnvelopeId`. `history()` returned `EnvelopeRecord`s. `get_transfer` took an
`&EnvelopeId`.

Four public methods answered the question "what is the balance", and nothing
told a caller which one to reach for. One of them, `append_cache_point`, was
cache maintenance. Two of them, `with_snapshot_interval` and
`with_projection_grace_ms`, were knobs that no caller outside the tests had ever
set.

## Decision Drivers

* Ceremony that a caller cannot skip is worse than ceremony a caller chooses.
* One concept, one name. Two names for one thing cost every reader the work to
  learn that the two are the same.
* A name must say which of two similar operations a call site reached.
* The removal of a published name is cheap now, and expensive after 0.4.0 ships.

## Considered Options

#### Leave the surface and document it better

Write the distinctions down rather than remove them.

**Pros:**

* Good, because nothing breaks for anyone.

**Cons:**

* Bad, because the `Arc` and the `_ref` pair have nothing true to document.
  Nothing uses the first. The second names a difference that does not exist.
* Bad, because documentation that explains an avoidable choice is a cost on
  every read.

#### Rename `Envelope` to `Transfer` throughout, and collapse the pair

Give the resolved form and the intent one shared word.

**Pros:**

* Good, because one word then covers the whole pipeline.

**Cons:**

* Bad, because the two are genuinely different. One is the movements that a
  caller wrote. The other is the postings to consume and to create. One word for
  both hides the resolve step that ADR-0001 exposes on purpose.

#### Collapse `balance` and `compute_balance` into one method

One way to ask for a balance.

**Cons:**

* Bad, because all of `tests/projection.rs` is a differential test. It compares
  two independent derivations of the same number, and `compute_balance` is the
  reference. With one method there is nothing left to compare against. A dropped
  tail, or an error of one in the fold, is then no longer observable.
* Bad, because the commit path must read the authoritative sum to enforce the
  overdraft floor. It must never read the cache (ADR-0011, item 6).

#### Fix the four separately, and keep every distinction that is real (chosen)

## Decision Outcome

Chosen option: remove what nothing used and what was a duplicate, rename what
misled a reader, and keep every distinction that has something behind it.

* Every method takes `&self`. A caller that wants to share a ledger still wraps
  it in an `Arc`, which derefs. The signature no longer decides that for the
  caller.
* `movement_ref` and `pay_ref` are gone. `movement` and `pay` both stay, as the
  same call under two names. An exchange commits two legs that are not payments,
  and most callers do pay someone.
* `EnvelopeId` is `TransferId` now, and `EnvelopeRecord` is `TransferRecord`.
  `Envelope` and `EnvelopeBuilder` keep their names. So the everyday surface
  says transfer, and the resolved interior that `resolve` and `commit_envelope`
  expose says envelope.
* `compute_balance` is `balance_exact` now, and it sits beside `balance`.
  `append_cache_point` moves to a `Projection` handle that
  `Ledger::projection()` returns. The two knobs become one `ProjectionConfig`.

### Positive Consequences

* The README example lost its first line, and not one of the five examples
  mentions `Arc`.
* A call site says whether it took the cached read or the exact one.
* The rename changes nothing in storage. `TransferId` is a newtype over
  `[u8; 32]`, and its `ToBytes` passes the bytes straight through. Serde
  discards the struct name of a newtype. The event dedup key hexes the inner
  bytes. `TransferRecord` goes into columns rather than into one serialized
  blob. So there is no migration, and the schema said transfer everywhere
  already.
* `Ledger::projection()` gives the as-of read and the rebuild read on the
  roadmap a place to land.

### Negative Consequences

* This breaks a caller that already uses the library, on each of the four
  counts. Those are the `_ref` methods, both type names, `compute_balance`,
  `append_cache_point`, and the two knobs.
* `movement` and `pay` stay as two names for one call. That is a deliberate
  exception to the rule this record argues for.
* The accepted records still say `EnvelopeId` and `compute_balance`. Nobody
  edits a record to match later code, so each old name stays where its author
  wrote it.

## Links

* Follows [ADR-0014](0014-one-live-set-no-reservations.md), which removed the
  data model these shapes served.
* Supersedes the `TransferBuilder` clause of [ADR-0007](0007-subaccounts.md).
  The `_ref` methods that it added are gone, and a movement between subaccounts
  needs no separate name.
* Keeps [ADR-0011](0011-cached-balance-projection.md) item 5 intact under a new
  name, and moves the maintenance call it describes onto `Ledger::projection()`.
* Leaves the split between intent and envelope from
  [ADR-0001](0001-intent-api-movements-vs-envelopes.md) in place. Only the id
  type and the record type give up the internal word.
