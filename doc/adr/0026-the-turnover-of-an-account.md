# The turnover of an account, beside its balance

> Revised by [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md). The clearing
> rule is gone, and this record gives the clearing account as the reason the
> per-entry net was ruled out. The decision holds on its other ground: a net
> reports nothing for value that one entry routes through an account.
> [ADR-0035](0035-an-amount-carries-its-direction.md) restates the pair in
> directed terms.

* Status: accepted (amended by ADR-0034 and ADR-0035)
* Authors: C
* Date: 2026-12-15
* Targeted modules: `kuatia-storage`, `kuatia-storage-sql`, `kuatia`
* Associated tickets/PRs: none

## Context and Problem Statement

A balance says where an account stands. It cannot say how much passed through it. An account that took in 10000 and paid out 10000 stands at zero, and it is not idle. The only way to tell those apart was a replay of the whole transfer log for that account.

A cache point already snapshots the balance of one `(account, asset)` at a watermark ([ADR-0011](0011-cached-balance-projection.md)). A gross pair can ride in the same row and be read the same way.

## Decision Drivers

* The figure must be bounded by one account, or [ADR-0020](0020-every-read-is-account-scoped.md) forbids it.
* It must be monotonic. A turnover that falls is not a turnover.
* It must describe what the account transacted and not which postings carried it. The posting mechanics are an implementation of a movement, and a report that counts them reports the implementation.
* It must cost no more than the balance read already costs.

## Considered Options

The hard part is not where to store the pair. It is what the pair counts. Three decompositions were checked against every entry shape the ledger produces.

#### Count each leg, by the column it belongs in

A consumed credit leg and a created debit leg both take value out, so both are debits of the entry. The mirror for credits. This is what the dashboard already does for its two columns.

**Pros:**

* `credit - debit == balance`, exactly and always.
* It needs nothing but the legs, so it reads no annotation.

**Cons:**

* A floored payer that spends a posting of 100 to pay 30 reports a debit of 100 and a credit of 70 in change. The change never left the account.
* A compaction reports its whole folded set as traffic on both sides, and compaction moves no money ([ADR-0021](0021-compaction-of-an-accounts-live-postings.md)).

#### Net each entry, then put the net on one side

Fold an entry to its own net for the account, and let that net land on a single side.

**Pros:**

* The floored payer reports 30, which is what it owed.
* A compaction reports nothing, which is right.

**Cons:**

* Value routed through a clearing account inside one entry reports nothing at all, because the credit in and the debit out cancel inside the account. That is the one account where a turnover matters most, and the clearing rule introduces it.

#### Count the legs that face a counterparty, and derive the other side (chosen)

The credit side counts two legs. One is a created credit leg that carries a `payer`, which marks it as the destination of a movement and not change or a fold. The other is a consumed debit leg, because the removal of a debit returns value. The debit side is `credit - delta`: an account's balance can only rise by a credit, so whatever the credits do not account for went out. A compaction is skipped entirely.

**Pros:**

* Right on every shape that was checked. Those are a deposit, a payment from a floored payer, a payment from an unfloored one, a pass-through, a compaction and a reversal.
* The two totals face each other across the ledger. Every debit of 30 has a credit of 30 against it.

**Cons:**

* It reads `payer`, which was descriptive until now. See the negative consequences.

## Decision Outcome

Chosen option: count the legs that face a counterparty, and derive the other side. It was the only decomposition that is correct on every entry shape, and the clearing account of the clearing rule is what ruled the net out.

`BalanceProjection` now holds a `BalanceCachePoint` with `balance`, `debit_total` and `credit_total`. `Ledger::turnover` reads the closest cache point and folds the tail, exactly as `balance` does.

### Positive Consequences

* The read costs what the balance read costs, and it is bounded by one account.
* Both totals are magnitudes and neither ever falls, because nothing decrements a turnover.
* The mechanical figures, which are the postings consumed and created, stay recoverable from the posting rows. This record removes nothing.

### Negative Consequences

* `payer` now carries a reported figure. The posting side as a type and the type's own doc comment call it provenance, and it is deliberately outside the content address. So two envelopes that differ only in a payer annotation share a `TransferId`. A turnover is therefore a function of the stored record and not of the transfer id. That is acceptable, and it is written here so a later reader does not take the annotation for free text.
* A compaction is skipped by a metadata marker, so the fold reads the entry kind. [ADR-0021](0021-compaction-of-an-accounts-live-postings.md) already made that marker the way a reader tells a fold from a business entry.
* Every cache point written before this one lacks the pair, so migration 017 adds the two columns and then empties `balance_projection`. A zero on an old row would assert a turnover of zero at a watermark where the real figure is unknown. The pair is monotonic, so that understatement would never be corrected. An empty table costs nothing that matters. [ADR-0011](0011-cached-balance-projection.md) calls a cache point a disposable, rebuildable accelerator and never the source of truth. So the next balance read folds from zero, and it appends a fresh one. No balance changes, and no posting is touched. An amount column already holds the signed value, so a row stored negative comes back as a debit leg with its magnitude.

## Links

* Amends [ADR-0011](0011-cached-balance-projection.md), which owns the cache point this pair rides in.
* Constrained by [ADR-0020](0020-every-read-is-account-scoped.md). The read is bounded by one account, so it is permitted. It is not the cross-account aggregate that was removed before 0.4.0.
* Follows the posting side as a type, which made the two sums name themselves.
* Forced by the clearing rule, which ruled out the per-entry net.
* Carried by migration 017, a per-dialect pair because [ADR-0013](0013-native-money-columns.md) made the amount columns native.
