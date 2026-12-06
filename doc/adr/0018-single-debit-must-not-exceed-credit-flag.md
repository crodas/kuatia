# Collapse account policy into a single debit-must-not-exceed-credit flag

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-07-16
* Targeted modules: `kuatia-types` (`AccountFlags`, `Account`), `kuatia-core`
  (`validate.rs`, `posting_resolution.rs`), `kuatia-storage-sql`
* Associated tickets/PRs: N/A

## Context and Problem Statement

[ADR-0004](0004-account-policies-overdraft-model.md) modeled the balance rules
of an account as a closed `AccountPolicy` enum with five variants. Those were
`NoOverdraft`, `CappedOverdraft { floor }`, `UncappedOverdraft`, `SystemAccount`
and `ExternalAccount`.

In practice only one distinction earned its keep. Can this account's balance go
negative, or can it not? The capped floor, the `System` and `External` labels,
and the `Uncapped` variant all reached the same runtime behaviour, which is
overdraft allowed and no floor.

Each of them still cost an enum to serialize, a SQL column, a match arm in
resolve and in validate, and a dashboard DTO.

We want a single, legible knob for that one question.

## Decision Drivers

* **One real distinction**: once the floor goes, the only balance rule the
  domain enforces is overdraft allowed against overdraft forbidden.
* **Fewer parts**: a flag travels in the `AccountFlags` round-trip that exists.
  It needs no separate enum, no column and no DTO.
* **Legible vocabulary**: `debit_must_not_exceed_credit` names the invariant
  directly.
* **Safe default**: a deposit, a withdrawal, and a system or boundary account
  all need to hold the negative side of value. So the default must permit
  overdraft.

## Considered Options

#### Option 1: Keep the `AccountPolicy` enum (ADR-0004)

**Cons:**

* Bad, because four of the five variants behave identically once the floor is
  gone.
* Bad, because it carries a serialized enum, a SQL column, a match in resolve
  and in validate, and a dashboard DTO. All of that holds one boolean of
  information.

#### Option 2: Keep a bounded floor (`CappedOverdraft`)

**Cons:**

* Bad, because the floor is best-effort alone under concurrency, as
  [ADR-0003](0003-dumb-storage-saga-recovery.md) says. So it never was a hard
  guarantee.
* Bad, because the application above the ledger enforces a credit-line limit
  better than a soft bound inside the ledger does, when anything needs one.

#### Option 3: A single `AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT` bit

The account either carries the flag or does not.

With the flag, the balance must not go negative, and the account must not hold a
negative posting.

Without it, overdraft is allowed without bound. A shortfall becomes a negative
offset posting, and the transfer records if it conserves value per asset.

Overdraft is the default.

**Pros:**

* Good, because it keeps the one distinction that matters and drops the rest.
* Good, because it reuses the `AccountFlags` bitfield and its storage
  round-trip, as a bit in the system range. So there is no new column, and
  `policy` goes.
* Good, because `Account::debit_must_not_exceed_credit(id)` names the invariant.

**Cons:**

* Bad, because the ledger can no longer express the capped credit-line floor.
  That moves to the application, if anything needs it.
* Bad, because the `System` and `External` intent labels are gone. A boundary
  account is now an ordinary account that permits overdraft.

## Decision Outcome

Chosen option: **Option 3, a single `DEBIT_MUST_NOT_EXCEED_CREDIT` flag**, with
overdraft allowed by default.

Validation forbids a negative posting, and rejects a negative projected balance,
for an account with the flag alone. Resolution covers a shortfall with a
negative offset posting for an account that permits overdraft alone. Migration
`006_drop_policy.sql` drops the `policy` column from the SQL schema.

### Positive Consequences

* One legible knob per account. The ledger enforces exactly one balance rule.
* A smaller surface. There is no `AccountPolicy` enum, no policy column and no
  policy DTO.

### Negative Consequences

* The ledger enforces no capped floor. A credit line is an application concern.
* The model still holds no mirror constraint, which would be a balance ceiling
  where credits must not exceed debits. A balance rule is still a floor alone,
  and that floor is now zero.
* No type carries the intent of an account any more, whether that intent is a
  customer, a boundary or a system account. A reader takes it from the flag plus
  the context.
* A debit can now go past the available postings of an account that was a
  `SystemAccount` or an `ExternalAccount`. That account absorbs the shortfall as
  a negative offset posting, and it no longer fails with `InsufficientFunds`.
  This changes nothing for a deposit, because a deposit nets to zero on the
  boundary account. It is a change of behaviour for a direct over-debit.
* The removal of `policy` from the canonical preimage of `Account` bumps
  `CANONICAL_VERSION` from 4 to 5. So every account snapshot hash changes. A
  persisted transfer keeps its original `EnvelopeId` and stays consistent with
  itself. A saga that is in flight across the upgrade re-validates on recovery.
  It then either aborts cleanly or rolls forward, and it corrupts no state, as
  ADR-0003 says.

## Links

* Supersedes [ADR-0004](0004-account-policies-overdraft-model.md).
* Builds on [ADR-0001](0001-modified-utxo-signed-postings.md), which gives the
  signed postings.
* Background on the floor under concurrency:
  [ADR-0003](0003-dumb-storage-saga-recovery.md).
* Background: [accounts.md](../accounts.md),
  [accounting-mapping.md](../accounting-mapping.md).
