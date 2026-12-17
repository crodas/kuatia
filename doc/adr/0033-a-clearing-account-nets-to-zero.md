# A clearing account nets to zero

* Status: accepted
* Authors: C
* Date: 2026-12-15
* Targeted modules: `kuatia-types`, `kuatia-core`, `kuatia-storage`, `kuatia`
* Associated tickets/PRs: none

## Context and Problem Statement

[ADR-0012](0012-single-debit-must-not-exceed-credit-flag.md) gave an account a floor at zero and [ADR-0027](0027-a-balance-ceiling.md) gave it a ceiling. Each bounds the balance on one side and permits a range on the other.

An account that value only passes through has no bound to set. A clearing or a suspense account must hold nothing at rest. A debit must match every credit it takes, and a credit must match every debit. The floor permits any positive balance and the ceiling permits any negative one, so neither says it.

The gap was recorded in [ADR-0027](0027-a-balance-ceiling.md) and left open.

## Decision Drivers

* A bound on a balance needs the authoritative balance inside the commit transaction. An application that reads and then commits cannot reproduce it.
* The rule must not forbid a posting. Value has to pass through the account, which means the account takes legs of both sides.
* It must not be confused with the two existing bounds, which permit a range.

## Considered Options

#### A flag that bounds the balance at exactly zero (chosen)

`AccountFlags::BALANCE_MUST_NET_TO_ZERO` on bit 6. It is checked in `validate_and_plan` and re-checked inside the commit transaction as `CommitRejection::NotCleared`.

**Pros:**

* It is the only one of the four changes in this series that adds a rule, and not a read, a label or a representation. So it is the only one an application cannot reproduce.
* It bounds the balance and never a posting. A credit in and a debit out of the same entry net to zero, and one entry writes both.
* No column and no migration. Bit 6 was reserved and every account written before this leaves it clear.

**Cons:**

* A third bound to check, and the in-transaction aggregate now reads an account that carries any of three flags instead of any of two.

#### Both existing flags at once

Set the floor and the ceiling together and let the intersection be the point.

**Pros:**

* No new bit.

**Cons:**

* `create_account` already refuses the pair, and for a good reason. The floor forbids a debit leg as well as a negative balance. So the pair leaves an account unable to hold a posting of either side. A reversal of that refusal, to reach the clearing rule, would reintroduce exactly the account the refusal exists to prevent.

#### Leave it to the application

Read the balance after each entry and refuse the next one.

**Pros:**

* No ledger change.

**Cons:**

* A concurrent entry can settle value between the read and the commit, so the rule would hold only while nothing else writes. A bound that holds under no concurrency is not a bound.

## Decision Outcome

Chosen option: a flag that bounds the balance at exactly zero, on bit 6.

`create_account` refuses it beside either balance constraint. The pair is redundant, and not contradictory. Each constraint permits a range on one side where the clearing rule permits one point. So the constraint could never reject anything a clearing rule admits, and a reader would still take it for a live rule. The rejection is `LedgerError::RedundantBalanceConstraint`, which is a different fault from `ConflictingBalanceConstraints` and says so.

### Positive Consequences

* A suspense account cannot quietly become a store of value.
* The rule is strict, not best effort, because the commit transaction re-checks it the way it re-checks the floor and the ceiling ([ADR-0015](0015-atomic-storage-commit.md)).
* It composes with the normal-side label of [ADR-0031](0031-an-account-declares-its-normal-side.md), which bounds nothing.

### Negative Consequences

* It forced the turnover fold of [ADR-0032](0032-the-turnover-of-an-account.md) to change. A net per account per entry reads a pass-through as no flow at all, because the two legs cancel inside the account. A clearing account is the one where the flow is the whole point.
* A single-movement transfer into a clearing account is always refused. Value reaches it only through a transfer that also takes the value out. That is a real constraint on how a caller writes the entry, and it is the rule and not a defect.
* Bit 7 is the last reserved system bit.

## Links

* Closes the gap [ADR-0027](0027-a-balance-ceiling.md) recorded.
* Beside [ADR-0012](0012-single-debit-must-not-exceed-credit-flag.md) and [ADR-0027](0027-a-balance-ceiling.md), and refused in combination with either.
* Amends [ADR-0014](0014-commit-safety-map.md), which maps each safety property to the layer that enforces it.
* Forced the fold in [ADR-0032](0032-the-turnover-of-an-account.md).
