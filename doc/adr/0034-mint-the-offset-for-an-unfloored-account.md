# An account with no floor mints its offset instead of selecting postings

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-11
* Targeted modules: `kuatia-core` (`posting_resolution`), `kuatia`
  (`ledger::commit`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

Resolve turned a net debit into postings in one way for every account. It read
the live postings of the account, summed the positive ones, and took one of two
branches. With enough positive value it selected largest-first and returned the
change. Short of it, an account that permits overdraft consumed every positive
posting and took a negative posting for the remainder.

Two costs came out of that.

The read is the whole live set of the account. The account at the boundary of
the ledger, where value enters, permits overdraft and holds the largest live set
there is, because nothing ever consumed its negative postings.

The consume is a race.
[ADR-0032](0032-compaction-of-an-accounts-live-postings.md) recorded it: every
transfer that debits a boundary account claims the same rows, so two concurrent
deposits race on the double-spend guard and one is rejected.

`TransferBuilder::deposit` worked around both. It pushed a negative
self-movement so the net debit on the boundary account came to zero, which
meant resolve never visited that account. The workaround is why a deposit was a
separate verb at all.

## Decision Drivers

* Selection exists to prove that an account holds what it owes. An account with
  no floor has nothing to prove.
* The deposit path must not read a set whose size grows with the whole ledger.
* Two deposits that touch no common account must not race.
* One rule for every account, so no verb has to route around the rule.

## Considered Options

#### Option 1: Keep selection for every account, and keep `deposit`

**Cons:**

* Bad, because the workaround has to stay, and so does the verb that carries
  it. [ADR-0033](0033-one-transfer-verb.md) then cannot happen.
* Bad, because a plain transfer out of a boundary account still pays the full
  read and still races.

#### Option 2: Keep selection, and read only the positive postings

Narrow the query with a predicate on the amount column, which
[ADR-0024](0024-native-money-columns.md) makes orderable.

**Pros:**

* Good, because a boundary account holds few positive postings, so the read is
  small.
* Good, because behaviour does not change at all.

**Cons:**

* Bad, because the race stands. Those few positive rows are exactly the rows
  every concurrent deposit would claim.
* Bad, because it adds a `PostingFilter` variant and a conformance test for a
  query whose only caller wants to avoid reading.

#### Option 3: Mint the whole debit for an account with no floor

An account that permits overdraft creates one negative posting for the whole net
debit and consumes nothing. An account that forbids overdraft selects as before.

**Pros:**

* Good, because a deposit reads one account row and no postings.
* Good, because two deposits claim no common row, so they cannot race.
* Good, because the rule follows from what the flag means, rather than from a
  special case per verb.
* Good, because the envelope then conserves value as zero against zero, which
  is what `deposit` already produced.

**Cons:**

* Bad, because an account with no floor stops consuming its own positive
  postings. Its live set grows with every transfer that debits it.
* Bad, because a reader who expects a payment to spend a posting has to learn
  that only a floored account does.

## Decision Outcome

Chosen option: **Option 3**.

An absent account still counts as one that forbids overdraft, so a caller that
under-fetches gets `InsufficientFunds` and never minted value.
`InsufficientFunds` can now only come from an account that forbids overdraft.

The live set of an unfloored account is netted by the compaction
[ADR-0032](0032-compaction-of-an-accounts-live-postings.md) already added. A
balance read of that `(account, asset)` folds the set once a `COUNT(*)` passes
`ProjectionConfig::compaction_threshold`, as best-effort background work, and
`Ledger::compact(account, asset)` folds it on demand. No new trigger is added
here: the one that exists already fires on the account this change makes grow.

### Positive Consequences

* A deposit costs one account read. It used to cost one aggregate over the
  largest live set in the ledger.
* Concurrent deposits to different accounts touch no common row.
* The resolve pass has two branches where it had three, and the shortfall
  arithmetic is gone.

### Negative Consequences

* The live set of an account with no floor only grows from its own debits, where
  selection used to net it. ADR-0032 called this out for the deposit path, and it
  now covers every debit of such an account. The read-triggered fold keeps up
  only for an account something reads the balance of: one that is written and
  never read grows until a caller calls `compact`.
* A funded account with no floor keeps its positive postings and takes a
  negative posting beside them. Its balance is the same either way, and a caller
  that wants the old behaviour sets `DEBIT_MUST_NOT_EXCEED_CREDIT`.
* `InsufficientFunds` is unreachable for an unfloored account, so an
  application that read it as a credit limit must set the flag instead.

## Links

* Enables [ADR-0033](0033-one-transfer-verb.md), which deletes the `deposit`
  verb this replaces.
* Builds on [ADR-0001](0001-modified-utxo-signed-postings.md), which gives the
  signed postings a negative posting is.
* Shifts the cost [ADR-0032](0032-compaction-of-an-accounts-live-postings.md)
  describes onto every debit of an unfloored account, and leans on the fold it
  added.
* The floor stays enforced where [ADR-0023](0023-atomic-storage-commit.md) puts
  it, inside the commit transaction.
* Background: [transfers.md](../transfers.md), [accounts.md](../accounts.md).
