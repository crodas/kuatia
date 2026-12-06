# Account policies as the negative-posting and floor gate

* Status: superseded by [ADR-0018](0018-single-debit-must-not-exceed-credit-flag.md)
* Authors: Cesar Rodas
* Date: 2026-06-29
* Targeted modules: `kuatia-types` (`AccountPolicy`), `kuatia-core` (`validate.rs`)
* Associated tickets/PRs: N/A

> **Superseded.** The closed `AccountPolicy` enum described here was collapsed
> into a single `AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT` bit, with overdraft
> allowed by default and the capped floor removed. See
> [ADR-0018](0018-single-debit-must-not-exceed-credit-flag.md). This document is
> retained as the historical record of the enum-based model.

## Context and Problem Statement

ADR-0001 makes value *signable*, so a posting can be negative, which is an
"offset position". But "can be negative" is not one truth for every account. A
customer wallet must never go negative. A credit line can go negative down to a
limit. A system or boundary account is unbounded by design.

Something must decide, per account, whether that account can hold a negative
posting, and how far it can go. So where does that rule live, and what shape
does it take?

## Decision Drivers

* **Per-account semantics**: the overdraft permission and the floor differ by
  the kind of account, not across the whole ledger.
* **Validation, not storage**: the rule belongs in the pure validator, which
  checks it on every transfer.
* **A closed, legible taxonomy**: a small set of named intents is easier to
  reason about and to audit than a free-form flag.
* **A boundary or system account**: a deposit and a withdrawal need an account
  that can go negative without limit. Value enters or leaves the ledger there.
  That must not read as a bug.

## Considered Options

#### Option 1: A single `allow_negative: bool` + `floor: Option<Cent>`

Two fields on the account control negativity and bound.

**Pros:**

* Good, because it is minimal and flexible.

**Cons:**

* Bad, because illegal combinations are representable (`allow_negative = false`
  with a non-zero floor) and must be guarded.
* Bad, because the intent stays implicit. A reader cannot tell a "customer
  wallet" from a "boundary account" by the fields alone.
* Bad, because a later kind has no natural home, and separate semantics for a
  system account and an external account are one such kind.

#### Option 2: Per-asset policy on each account

Policy varies by `(account, asset)`.

**Pros:**

* Good, because it lets one account be `NoOverdraft` in one asset and a credit
  line in another.

**Cons:**

* Bad, because it multiplies the configuration surface and the validation
  surface, for a need that the domain has rarely.
* Bad, because it complicates the account model. The policy is no longer a
  property of an account and becomes a matrix of account against asset.

#### Option 3: A closed `AccountPolicy` enum per account

The variants are `NoOverdraft`, `CappedOverdraft { floor }`,
`UncappedOverdraft`, `SystemAccount` and `ExternalAccount`. Only `NoOverdraft`
forbids a negative posting, and the other four permit one. `CappedOverdraft`
bounds it at `floor`, and the rest are unbounded.

**Pros:**

* Good, because each variant names an intent: a customer wallet, a credit line,
  a fee pool, a value boundary. An account then documents itself, and an audit
  can read it.
* Good, because an illegal state has no representation. A floor exists on
  `CappedOverdraft` alone.
* Good, because validation maps onto it cleanly. Reject a negative posting on
  `NoOverdraft`. Enforce `floor` on `CappedOverdraft`. Allow the rest.

**Cons:**

* Bad, because a new policy means a change to the enum. That is a deliberate
  event that someone reviews, rather than a change to a configuration file.
* Bad, because the model cannot express a per-asset variation. Something must
  model that on its own.

## Decision Outcome

Chosen option: **Option 3, a closed `AccountPolicy` enum per account**. It makes
the intent of an account explicit, and an audit can read it. It leaves an
illegal state with no representation. It maps directly onto the two validation
rules, which are the permission for a negative posting and the floor.

`SystemAccount` and `ExternalAccount` give a deposit and a withdrawal a
principled home. They are value boundaries that can go negative without limit.
So an unbounded negative is not an exception here.

### Positive Consequences

* Validation is a small match on the policy. `validate_and_plan` rejects a
  negative posting on `NoOverdraft` and enforces the `CappedOverdraft` floor.
  Another policy skips the floor check.
* An account documents its own risk posture, and an audit can read the intent
  from the type.

### Negative Consequences

* A new kind of account needs a change to the enum and to the validation. That
  is deliberate. It is not a change at runtime and not a change to a
  configuration file.
* A per-asset overdraft, if anything ever needs one, must sit on top of this
  model. It does not come free.
* The `CappedOverdraft` floor is *best-effort* alone under concurrency. See
  [ADR-0003](0003-dumb-storage-saga-recovery.md).

## Links

* Refines [ADR-0001](0001-modified-utxo-signed-postings.md), which gives the
  signed postings.
* The tradeoff for the floor under concurrency:
  [ADR-0003](0003-dumb-storage-saga-recovery.md).
* Background: [accounts.md](../accounts.md).
