# The side of a posting is a type, not a sign

* Status: accepted
* Authors: C
* Date: 2026-12-15
* Targeted modules: `kuatia-types`, `kuatia-core`, `kuatia-storage`, `kuatia-storage-sql`, `kuatia`
* Associated tickets/PRs: none

## Context and Problem Statement

A posting carried one signed `Amount`, and the sign was the only record of which side an entry landed on. Three costs followed.

The central invariant read as `sum(live) == 0` and not as a trial balance. Per-asset conservation compared `Σ consumed` against `Σ created`, which is not the same comparison as `Σ debits == Σ credits`.

A deposit proved itself with zero against zero. Resolution mints the offset for an account with no floor, so the envelope of a deposit consumes nothing and creates `-500` beside `+500`. Both sides of the check come to zero, and the 500 that moved appears in neither.

The side of an entry was one bit inside an integer. An arithmetic slip could invert a leg and still conserve value, and no type stopped it.

## Decision Drivers

* The side of an entry is what a reader of a ledger needs first, and the model never named it.
* A content address must not move. Every stored `TransferId` depends on the canonical preimage.
* The storage form must not move either. An amount column already holds an order-preserving 16-byte encoding of a signed value.
* An arithmetic mistake must be able to produce a wrong magnitude and not an inverted entry.

## Considered Options

#### A `Side` beside a non-negative magnitude (chosen)

`Side { Debit, Credit }` is a new type. `Posting` and `NewPosting` carry it beside an `Amount` that is a magnitude, so never negative. `Posting::signed()` applies the side where a signed value is what the work needs. `Side::split` is the inverse, and a storage read takes it.

`Amount` keeps its signed form, because a balance is a net and not a leg.

**Pros:**

* A caller names the side, so the sign is derived and never stated twice.
* A constructor refuses a negative magnitude, so the direction has one source.
* `Amount` is unchanged, so every balance, projection and projected bound keeps the one type it already had.
* The preimage and the amount columns keep the signed value, so nothing stored moves.

**Cons:**

* Two fields where there was one, and `signed()` at every place that folds value.
* A magnitude of zero carries a side that no stored sign can recover. The one commit path writes no posting of zero, so nothing observes it.

#### A tagged `Amount`, with no signed form at all

`Amount` itself becomes the tagged type and no value in the system is signed.

**Pros:**

* Cleaner in principle: one type, one representation, no `signed()` anywhere.

**Cons:**

* A balance is a signed net. So are a cache point, a projected bound and a conservation sum. Each one then needs a second type, and the cleanliness is apparent rather than real.
* Every balance read gains a conversion the caller has to understand.

## Decision Outcome

Chosen option: a `Side` beside a non-negative magnitude. It gives the side a constructor without disturbing the arithmetic that a balance needs, and it leaves the content address and the amount columns alone.

`Cent::saturating_neg` was added for it. `signed()` must be total, because the `ToBytes` of the preimage returns bytes and not a `Result`, and a magnitude is non-negative by construction, so the saturation point is unreachable.

### Positive Consequences

* `CANONICAL_VERSION` holds at 6 and the golden vector does not move, which is the proof that no stored hash changed.
* Debit and credit become the native vocabulary. `doc/accounting-mapping.md` loses most of its UTXO-wrinkle section.
* A reader of a posting row sees the side and the quantity apart.

### Negative Consequences

* Every sign-dependent call site had to be read and decided. There were sixty.
* The per-envelope check did not get stronger. A consumed posting is a deleted credit leg and a change posting is a credit leg with no business counterpart, so conservation stays `Σ consumed == Σ created` with the tag standing in for the sign. The claim this record makes is the global live identity and nothing more.
* `Side` names a leg and never a normal side of an account. Without a second statement a reader takes it for one, so [ADR-0031](0031-an-account-declares-its-normal-side.md) ships beside it.

## Links

* Supersedes the signed-posting model, whose record is removed.
* Refines [ADR-0001](0001-intent-api-movements-vs-envelopes.md), because a movement still states a positive amount and the side comes from which argument it was written as.
* Followed by [ADR-0031](0031-an-account-declares-its-normal-side.md), which separates the side of a leg from the normal side of an account.
* Constrained by [ADR-0019](0019-value-date-separate-from-commit-time.md), which owns the canonical version this record had to leave alone.
