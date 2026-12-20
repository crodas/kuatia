# Every account selects, and a bound is a rule about a leg

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-19
* Targeted modules: `kuatia-types` (`account`), `kuatia-core`
  (`posting_resolution`, `validate`), `kuatia-storage` (`tx`, `store`), `kuatia`
  (`ledger::commit`, `ledger::lifecycle`, `error`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

This record consolidates two earlier ones. The first decided that a bound is a
rule about a leg, and the second removed the clearing rule, which that first
decision left no step to live in. It also absorbs the two facts that stand from
the record that added the ceiling flag. One subject is one record.

A UTXO entry carries its own proof. An envelope names the postings it consumes
and the postings it creates, so conservation is checkable from that content
alone. The one fact it cannot carry is whether those rows were live, and the
claiming delete settles that atomically on single rows
([ADR-0012](0012-atomic-storage-commit.md)).

Two decisions moved the floor away from that proof.

The minted offset let an account with no floor mint the whole of what it owed
and consume none of its own legs. So the account at the boundary of the ledger
proved nothing from the content of an entry.
[ADR-0013](0013-native-money-columns.md) then put an exact balance aggregate
inside the commit transaction to bound what selection no longer bounded.

A floored account paid for both. Selection read its live set, validation read
its balance, and the commit transaction read that balance again.
[performance.md](../performance.md) stated the cost in one line: the minted
offset had selection read that set, and ADR-0013 had the balance guard sum it
inside the transaction. Both were true, and both paid for the same scan.

A third bound, the clearing rule, existed only inside that balance step.
`AccountFlags::BALANCE_MUST_NET_TO_ZERO` pinned a balance at exactly zero, and
an entry that left any value behind was refused as `NotCleared`.

## Decision Drivers

* An entry must prove its own correctness. That is what the model is for.
* A guard written three times is a guard that can disagree with itself.
* A balance bound is an aggregate over many rows under a lock. A claim on a row
  is one row.
* The rule must hold for a withdrawal, not only for a payment.
* An account states one rule about its balance. Three flags where two carry the
  intent is a surface a reader has to learn.

## Considered Options

#### Option 1: Keep the split, and remove the clearing rule alone

**Pros:**

* Good, because it is the smallest change, and it keeps every cost where it is.

**Cons:**

* Bad, because the floor stays enforced three times.
* Bad, because the boundary account still proves nothing from its own content.

#### Option 2: Delete selection, and read one balance per commit

Every account mints what it owes, and the commit transaction is the only check.

**Pros:**

* Good, because resolve becomes pure and reads nothing at all.
* Good, because a funding entry costs one account row.

**Cons:**

* Bad, because correctness then rests on an aggregate rather than on the content
  of an entry. That is the property the model exists for.
* Bad, because the live set of a floored account would only grow, while a guard
  read that set on every commit. A wallet written and never read would get
  slower without bound.

#### Option 3: Every account selects, and a bound names the leg it forbids

A bound states which leg an account may create, and nothing else:

| Account | Creates a debit leg | Creates a credit leg |
|---|---|---|
| `DEBIT_MUST_NOT_EXCEED_CREDIT` | no | yes |
| `CREDIT_MUST_NOT_EXCEED_DEBIT` | yes | no |
| default | yes | yes |

An account covers a net it cannot create the leg for by consuming its own legs
of the other side, and it takes back the change. An account with no bound
consumes what it holds and mints only the uncovered part.

**Pros:**

* Good, because each bound then follows from the legs the account can own. A
  floored account owns credit legs only, so their sum cannot fall below zero. A
  ceiling account owns debit legs only, so the negated sum cannot rise above
  zero.
* Good, because a stateless rule has no time-of-check window. Neither bound
  needs the account lock to be correct.
* Good, because the commit transaction reads no balance at all.
* Good, because the live set of an account with no floor nets down, where the
  minted offset left it only growing.
* Good, because the clearing rule then has nowhere to live, and the balance
  surface comes to two flags that are proved one way.

**Cons:**

* Bad, because it restores the two costs the minted offset removed. A funding
  entry reads the boundary account's live set, and two concurrent entries that
  debit that account claim the same legs, so one is rejected.
* Bad, because it reverses what the ceiling record said about bounding a leg.
* Bad, because an account stored with the clearing bit set becomes unbounded.

## Decision Outcome

Chosen option: **Option 3**.

### The two bounds

`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT` forbids a created debit leg, and
`AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT`, on bit 4, forbids a created credit
leg. Step 8 of `validate_and_plan` refuses a forbidden leg as
`ValidationError::LegForbidden`, which carries the side and states both bounds.
It reads no balance, and neither does the commit transaction.

`Ledger::create_account` refuses both flags together as
`LedgerError::ConflictingBalanceConstraints`. The pair forbids both created
legs, so such an account could create no leg at all and could take part in no
entry.

The ceiling record held that a ceiling can bound a balance and never a posting,
"because a credit leg is what every credit creates, so an account that could
hold none could never receive value at all". That is wrong. Such an account
receives value by consuming the debit legs it issued.

A withdrawal is the case that proves it, and the case a rule stated against the
net of an entry would refuse. A withdrawal credits the boundary account, so its
net on that entry is positive even when its balance stays far below zero. Stated
against the leg, a withdrawal of 200 from a boundary at a debit of 1000 consumes
the debit leg of 1000 and returns 800 as a smaller debit leg. The account ends
at a debit of 800, it holds no credit leg, and the entry conserves value.

### The clearing rule

A rule about a leg names a side, and a side admits a range. So it cannot state a
balance pinned at one point, and the clearing rule had no home left.

Bit 6 becomes `RESERVED_6` and keeps its value, because every bit has a named
constant so `from_bits_truncate` never discards a set bit on the storage read
path. No column changes and no migration is needed.

`Account::balance_must_net_to_zero`, `must_net_to_zero`,
`ValidationError::NotCleared`, `CommitRejection::NotCleared` and
`LedgerError::RedundantBalanceConstraint` are all removed. That last one existed
only to refuse the clearing rule beside a bound. A caller that needs a suspense
account that never settles checks the balance itself, or reads `turnover`
against it. The floor beside the ceiling already refuses exactly the account the
clearing rule described.

### Change

Change names its own owner as its payer. A ceiling account returning part of a
consumed issuance and one issuing fresh value both create a debit leg with the
same owner and no payer, and a turnover read that cannot tell them apart reports
value that never moved ([ADR-0026](0026-the-turnover-of-an-account.md)).

### Positive Consequences

* Validation reads no balance. `constrained_balance_keys`, the balance key set
  of `RequiredState`, the loader's aggregate and its under-fetch guard are all
  gone, and so is `LedgerError::UnderFetchedState`.
* The commit sequence keeps the account locks, the claiming delete, and the
  freeze and close guards. Every one is a single row. `CommitRejection` names no
  bound, and `LedgerTx` has no balance method. `SurplusExceeded` goes with the
  aggregate it needed.
* `SpentPosting` collapses to a `PostingId`. Its owner and asset existed only to
  key the aggregate, so the `RETURNING` list narrows to the two id columns.
* The balance surface is two flags, and each one names the leg it forbids.
* The preimage writes the same bytes, so `CANONICAL_VERSION` holds at 6 and the
  golden vector does not move. Renaming bit 6 changes no bit value, so no
  account snapshot hash moves either.

### Negative Consequences

* A funding entry reads the live set of the boundary account, where the minted
  offset had it read one account row. That read is the one this costs most, and
  it proves the least: a boundary account holds debit legs only, so the scan
  returns nothing selection can use, and that set is the one that grows with the
  whole ledger. On a SQLite file with compaction off, a commit against it went
  from 1.03 ms to 7.8 ms. See [performance.md](../performance.md).
* An atomic batch stops amortising. The saving
  [ADR-0024](0024-an-atomic-batch-of-transfers.md) measures is the `fsync`, and
  that scan dwarfs it.
* Two concurrent entries that debit one boundary account claim the same legs, so
  one is rejected as a double spend. ADR-0021 named that race first.
* Compaction is what bounds both costs, and it is now load-bearing for the
  boundary account rather than merely useful.
* An account stored with bit 6 set loses its rule silently. The release notes
  must say so, and an operator has to find those accounts.
* A pass-through that must not settle is now the application's assertion.
* The ceiling is not retrofittable to an account that already holds a credit
  balance. The public API moves lifecycle bits alone, and a transition that
  added this one would leave an account in breach of its own rule.
* An intent that resolves against an upgraded ledger yields a different
  `TransferId`, because the envelope it resolves to differs. An idempotency key
  taken from an intent rather than from a stored receipt is not stable across
  this change.

## Links

* Supersedes the minted offset, the clearing rule, and the balance ceiling,
  whose premise and both enforcement points this record reverses.
* Removes the in-transaction aggregate of
  [ADR-0013](0013-native-money-columns.md). The exact money columns stay, and
  `balance_exact` still reads them.
* Leans on the claiming delete of [ADR-0012](0012-atomic-storage-commit.md),
  which is now the whole of the state a commit reads.
* Leans on [ADR-0021](0021-compaction-of-an-accounts-live-postings.md) for both
  restored costs.
* Keeps the one verb of [ADR-0022](0022-one-transfer-verb.md). That verb was a
  workaround for a cost and not for a correctness gap, and the shortfall branch
  covers a funding entry on its own.
* Its figures are in [performance.md](../performance.md).
* Background: [accounts.md](../accounts.md), [transfers.md](../transfers.md).
