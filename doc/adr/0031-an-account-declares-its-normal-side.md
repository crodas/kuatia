# An account declares the side it normally stands on

* Status: accepted
* Authors: C
* Date: 2026-12-15
* Targeted modules: `kuatia-types`, `kuatia`
* Associated tickets/PRs: none

## Context and Problem Statement

[ADR-0030](0030-the-side-of-a-posting-is-a-type.md) gave a posting a `Side`. That names one leg. It is not a statement about the account the leg lands on, and the two are different: a credit-normal account still takes debit legs.

A reader who sees only the leg tag takes it for the account's own side. A chart of accounts needs the second statement, because it reports every balance as a positive figure on the account's own normal side, and a figure on the other side as a contra balance.

A signed balance in this ledger is a net credit position. A credit leg signs positive and a debit leg signs negative, so an account built from credits reads positive and one built from debits reads negative. That is the arithmetic a bound and a conservation sum need. It is not how a report reads.

## Decision Drivers

* The leg tag must not be mistaken for a statement about the account.
* A report needs a figure on the account's own side, and the ledger holds a net.
* An account carries no accounting class (see [accounts.md](../accounts.md#accounts-carry-no-accounting-class)), and this record must not quietly introduce one.
* Nothing stored may move.

## Considered Options

#### A flag that declares the normal side and enforces nothing (chosen)

`AccountFlags::CREDIT_NORMAL` on bit 5. Debit normal is the default, which is the flag unset. `Ledger::balance_in_normal_side` reads it and orients the balance.

**Pros:**

* One bit, no column, no migration. The preimage already hashes `flags.bits()`, and every account written before this leaves bit 5 clear, so `CANONICAL_VERSION` holds. That is the argument [ADR-0027](0027-a-balance-ceiling.md) made for the ceiling.
* It conflicts with neither balance constraint, because it bounds nothing.
* It is the one flag a report reads rather than a guard.

**Cons:**

* A flag that enforces nothing can be set wrongly and nothing complains. Only the oriented read is affected, and a wrong orientation is visible in the figure.

#### A full accounting class on the account

An asset, liability, equity, income or expense dimension.

**Pros:**

* It would let the ledger group a balance sheet.

**Cons:**

* The grouping is a cross-account aggregate, which [ADR-0023](0023-every-read-is-account-scoped.md) says is not the library's to answer.
* A class is a much larger decision than an orientation, and it is still open. This record must not settle it by accident.

## Decision Outcome

Chosen option: a flag that declares the normal side and enforces nothing. It is the smallest statement that lets a report orient a figure, and it decides nothing about an accounting class.

`balance_in_normal_side` returns the signed balance unchanged for a credit-normal account, because such an account is normally net credited and already reads positive. For a debit-normal account it returns the negation. A figure that comes back negative is a contra balance.

### Positive Consequences

* A boundary account that mints its debits states 500 where `balance` says -500.
* The leg tag and the account statement are separate types, so neither can be read as the other.
* The read stays bounded by one account, so [ADR-0023](0023-every-read-is-account-scoped.md) holds.

### Negative Consequences

* The default is debit normal, and an account that holds value is credit normal. So the common case is the one a caller has to state. The alternative was to default to credit normal, which would have made a boundary account the explicit one and read worse against a chart of accounts, where the debit-normal classes come first.
* A caller who sets no flag and calls the oriented read gets the negation of the balance. The doc comment says so, and the plain `balance` is the read for anyone who wants the net.

## Links

* Follows [ADR-0030](0030-the-side-of-a-posting-is-a-type.md), and ships with it.
* Beside [ADR-0012](0012-single-debit-must-not-exceed-credit-flag.md) and [ADR-0027](0027-a-balance-ceiling.md), which own the two balance constraints this flag does not touch.
* Constrained by [ADR-0023](0023-every-read-is-account-scoped.md).
