# The ledger records no normal side

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-29
* Targeted modules: `kuatia-types` (`account`, `amount`), `kuatia`
  (`ledger::balance`, `ledger::lifecycle`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

[ADR-0025](0025-an-account-declares-its-normal-side.md) put
`AccountFlags::CREDIT_NORMAL` on bit 5. It declares the side an account is
normally on, it enforces nothing, and `Ledger::balance_in_normal_side` is the
one read of it.

[ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md) left the account with three
shapes: it may create no debit leg, it may create no credit leg, or it is
unbounded in both directions. The declared normal side is the one field beside
those three that calls itself a property of the account, and it decides nothing
the ledger does.

Two facts now argue against it that did not hold in full when ADR-0025 was
written.

[ADR-0035](0035-an-amount-carries-its-direction.md) made a balance a directed
amount, so a balance already names the side it stands on and prints
`250.00 USD Dr`. ADR-0025 answered a signed integer whose sign a caller had to
interpret. That reader is gone.

Neither reference ledger records a normal side. TigerBeetle has no such flag,
and its `code` field is "a user-defined enum denoting the category of the
account", so the normal side follows from a category only the application reads.
Formance has no account type at all, and its documentation states the omission:
the ledger "stays flexible on accounting business rules, account classification,
debit/credit conventions". Both make the caller orient the figure, because
neither stores enough to do it for them.

## Decision Drivers

* An account carries no accounting class
  ([accounts.md](../accounts.md#accounts-carry-no-accounting-class)), and the
  normal side is part of that class. Half a class on the record is worse than
  none.
* The flag is read by one method. Nothing in `kuatia-core`, `kuatia-storage`,
  `kuatia-storage-sql` or `kuatia-dashboard` reads it.
* `balance_in_normal_side` costs an account read on top of the balance read,
  which is the price of keeping the class in the ledger.
* A bit in the system range is scarce. Bits 0 to 7 are the whole of it.

## Considered Options

#### Keep the flag

Leave `CREDIT_NORMAL` and `balance_in_normal_side` as they stand.

**Pros:**

* Good, because the ledger knows the class, so a report needs no second table.
* Good, because it is a lead over both reference ledgers.

**Cons:**

* Bad, because it is a class dimension on a record that states it has none.
* Bad, because the orientation it gives is one call to `Amount::reversed`.

#### Replace it with a `code` field

Delete the flag and add a `u16` category to `Account`, as TigerBeetle has. The
normal side then follows from the code, in the application.

**Pros:**

* Good, because a category answers the question a chart of accounts asks, and
  the normal side is one consequence of it.

**Cons:**

* Bad, because a category is a larger decision than an orientation, and
  recommended record 8 of [README.md](README.md) holds it open.
* Bad, because it needs a column, a migration and a change to the account hash,
  so every snapshot id moves.

#### Remove it and record nothing (chosen)

Delete the flag, the two `Account` methods and `Ledger::balance_in_normal_side`.
A caller that wants a figure on the other side flips it with `Amount::reversed`.

**Pros:**

* Good, because the three bound shapes are then the whole account model.
* Good, because it removes a read without removing a capability.

**Cons:**

* Bad, because a caller that prints a chart of accounts must hold the class
  itself.

## Decision Outcome

Chosen option: remove it and record nothing.

`AccountFlags::CREDIT_NORMAL` becomes `RESERVED_5` and keeps its bit value,
because every bit must have a named constant so `from_bits_truncate` discards no
set bit on the storage read path. ADR-0034 did the same for bit 6.
`Account::credit_normal`, `Account::is_credit_normal` and
`Ledger::balance_in_normal_side` are all removed.

A report orients a figure with `Amount::reversed`, and which accounts take that
flip is the caller's to decide. The examples show both cases: a boundary mints
debit legs and takes the flip, and an account that holds credit legs already
stands where a report reads it.

Where the class belongs is unchanged and already recorded. `metadata` holds a
class that something only reports on, and a user-defined `AccountFlags` bit
holds one the ledger must gate a book on.

### Positive Consequences

* The account record states one kind of fact: what the account may create, and
  where it stands in its lifecycle.
* `Amount::reversed` is the whole orientation surface, and it reads nothing.
* Bit 5 returns to the reserved range.

### Negative Consequences

* An account row stored with bit 5 set loses its declaration silently, with no
  error and no migration to catch it. ADR-0034 left bit 6 the same way.
* A caller that printed a chart of accounts must now carry the debit-normal or
  credit-normal class itself.
* Kuatia gives up a figure neither reference ledger derives. The judgement is
  that the figure was one method call away from the caller anyway.

## Links

* Supersedes [ADR-0025](0025-an-account-declares-its-normal-side.md)
* Builds on [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md), which left the
  three account shapes this record makes the whole model
* Builds on [ADR-0035](0035-an-amount-carries-its-direction.md), which made a
  balance name its own side
