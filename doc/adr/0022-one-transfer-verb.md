# One verb for a transfer

> Revised by [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md). The minted
> offset this record depends on is gone, and every account selects before it
> mints. The one verb holds, because that verb answered a cost and not a
> correctness gap. An amount also carries its direction now
> ([ADR-0035](0035-an-amount-carries-its-direction.md)), so no posting takes a
> sign.

* Status: accepted (amended by ADR-0034)
* Authors: Cesar Rodas
* Date: 2026-12-11
* Targeted modules: `kuatia-types` (`transfer`), `kuatia` (`ledger::commit`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

`TransferBuilder` carried four verbs, and all four pushed the same `Movement`.

`pay(from, to, amount)` called `movement(from, to, amount)` and did nothing
else. ADR-0015 kept both names on purpose, and called that a deliberate
exception to the rule it argued for.

`withdraw(from, amount, external)` was `movement(from, external, amount)` with
the arguments in another order.

`deposit(to, amount, external)` was the only one that did work. It pushed two
movements: a negative self-movement on the external account, and a positive
movement to the target. So the net debit on the external account came to zero.

So a caller met four names for one operation, and three of them hid which side
of the movement each argument landed on. The fourth taught a caller that a
deposit is a different kind of thing, which it is not.

TigerBeetle names one operation. A transfer has a debit account, a credit
account and an amount. What an account can do with it is a property of the
account.

## Decision Drivers

* One concept, one name. ADR-0015 already made the case, and then kept an
  exception.
* A verb must say which side each argument lands on. `deposit(to, amount,
  external)` names the credit side first and `withdraw(from, amount, external)`
  names the debit side first.
* The removal of a published name is cheap now, and expensive after 0.4.0
  ships.
* The common case must not need a builder.

## Considered Options

#### Option 1: Keep the four verbs and document them better

**Pros:**

* Good, because nothing breaks for anyone.

**Cons:**

* Bad, because `pay` and `movement` have nothing true to document. They are one
  call.
* Bad, because `deposit` only earned its keep through the selection cost it
  avoided, and the minted offset removes that cost from every transfer.

#### Option 2: One verb named `movement`

The name the type already has.

**Pros:**

* Good, because `Transfer` holds movements, so the verb matches the field.

**Cons:**

* Bad, because a caller writes a transfer and reads about a movement. The word
  the API uses everywhere else is transfer.

#### Option 3: One verb named `transfer`, plus a one-shot on `Ledger`

`TransferBuilder::transfer(debit, credit, amount)` is the only verb.
`Ledger::transfer(debit, credit, amount, reference)` commits the
single-movement case with no builder.

**Pros:**

* Good, because the word a caller reads in the type names is the word the verb
  uses.
* Good, because the argument order is debit, then credit, then amount, every
  time.
* Good, because the common case is one line and the builder stays for a book, a
  value date, or a compound entry.

**Cons:**

* Bad, because a `Transfer` is then assembled by calls named `transfer`. The
  journal-entry reading of the journaling model keeps `Movement` as the line of
  an entry, so the type names stay right. The verb and the container still
  share a word.

## Decision Outcome

Chosen option: **Option 3**.

`Movement` keeps its name. Its `amount` is now always positive: the sign of a
posting comes from the side it lands on, and no caller writes one. A zero or
negative amount is refused at `build`, as `TransferError::NonPositiveAmount`.
The same value used to reach the commit and fail there as a conservation
violation, which names the wrong cause.

The reference on `Ledger::transfer` is not optional. A transfer id is the hash
of its content, and a debit account that permits overdraft consumes nothing. So
two calls of the same amount between the same pair of accounts are one transfer,
and the second commit reports a replay. A caller that wants no reference uses
the builder, where the trap is documented on `reference`.

### Positive Consequences

* The quickstart lost its builder. Two lines fund an account and pay another.
* An argument list no longer has to be read against the verb to know which
  account is debited.
* A deposit and a withdrawal are the same call, so the difference between them
  is where the reader expects it: on the accounts.

### Negative Consequences

* This breaks every caller of `pay`, `deposit`, `withdraw` and `movement`.
* The verb and its container share the word transfer.
* `TransferError` and `LedgerError` each gain a variant for an amount that is
  not positive, which no caller could reach before.

## Links

* Supersedes the `TransferBuilder` clause of
  [ADR-0015](0015-public-api-vocabulary.md), which kept `movement` and `pay` as
  two names for one call.
* Depends on the minted offset, which removes the cost `deposit` existed to
  avoid.
* Leaves the intent and envelope split of
  [ADR-0001](0001-intent-api-movements-vs-envelopes.md) in place.
* Background: [transfers.md](../transfers.md).