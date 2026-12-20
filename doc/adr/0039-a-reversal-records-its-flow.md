# A reversal records its flow, and the gross of a reversal is its net

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-19
* Targeted modules: `kuatia-types` (`envelope`), `kuatia-core` (`reversal`),
  `kuatia` (`ledger::commit`, `ledger::balance`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

[ADR-0026](0026-the-turnover-of-an-account.md) says both totals of a turnover
are magnitudes and neither ever falls. One of them fell.

A payer that funds 500, pays 100, and then has that payment reversed read a
debit turnover of 100 before the reversal and 0 after it. The payee was correct
and symmetric at 100 on each side. A measurement found it, and no test asserted
the behaviour either way.

The cause is one rule meeting one omission. `reverse` re-creates each leg the
original consumed, and it names no payer on the new leg
(`crates/kuatia/src/ledger/commit.rs`). The fold counts a created credit leg
only when it carries a payer, because that is what marks a destination rather
than a mint. So the returned value counted on neither side, the debit side is
derived as `credit - delta`, and a credit the fold did not count came back as a
negative debit. `internals::directed` then takes the magnitude of what it is
given, so a negative debit reads as a positive one and the sign of the error is
invisible.

## Decision Drivers

* A turnover must not fall. That is what ADR-0026 claims, and a caller reads the
  pair as monotonic.
* The pair must still sum to the balance, which is the identity ADR-0035 added.
* A mint and a reversal both re-create a leg with no payer, and they record
  opposite things.
* Change is not flow. An account that pays 100 from a posting of 500 did not
  transact 500.

## Considered Options

#### Let a reversal cancel the original turnover

**Pros:**

* Good, because a reversed entry then leaves no trace in the pair, which reads
  as tidy.

**Cons:**

* Bad, because a turnover is then a net and not a gross, so ADR-0026 is wrong
  rather than unimplemented.
* Bad, because the pair stops summing to the balance.

#### Name a payer on each re-created leg

**Pros:**

* Good, because the fold needs no new input and the existing payer rule then
  covers a reversal.

**Cons:**

* Bad, because a reversal returns value from every account whose created leg it
  consumes, and one payer field cannot hold several. The field would state a
  provenance that is not true.

#### Count a payerless created credit leg as a credit when the entry is a reversal

This is the mechanism the plan for this work proposed.

**Pros:**

* Good, because it is one condition beside the payer rule.

**Cons:**

* Bad, because it counts the whole re-created leg. The payer above would record
  a credit of 500 where only 100 came back, and a debit of 400 that never
  happened. The 400 is change the account never lost.

#### A marker, and the gross of a reversal is its net (chosen)

**Pros:**

* Good, because a reversal moves value once per account, so the net is the
  flow by construction.
* Good, because it needs no case for change, no case for a mint, and no new
  field on a posting.

**Cons:**

* Bad, because the fold grows a second entry-kind branch beside the compaction
  one.

## Decision Outcome

Chosen option: **the fourth**.

`REVERSAL_KEY` marks the envelope, beside `COMPACTION_KEY`, and
`kuatia_core::is_reversal` reads it. `reverse` writes it through
`reversal_metadata`, which merges the marker into the metadata the original
carried, so the reference of the entry being undone survives on the entry that
undoes it.

The fold then sets the credit side of a reversal to whatever its delta gained,
and the derived debit side becomes whatever the delta lost. For the payer above
that is a credit of 100 and no debit. For the payee it is a debit of 100, which
is what it already recorded.

The marker is necessary and not a convenience. A re-created leg and a minted leg
are the same shape: a created leg with no payer. A mint records no flow and a
reversal records it on both sides, so nothing in the envelope tells them apart.

### What it does not change

A reversal of a funding entry was already correct, and it stays correct. Such an
entry consumed nothing, so its reversal creates nothing and only consumes, and
the existing rules already reduce to the net there. The new branch gives the
same answer.

### Positive Consequences

* A turnover is monotonic again, which is what ADR-0026 claims and what a caller
  reads it as.
* The pair still sums to the balance across a reversal, and a test asserts it
  for both sides of one.
* A reversal of a reversal records flow a third time, rather than cancelling the
  second.

### Negative Consequences

* The content address of a reversal moves. Metadata is inside the preimage
  (`crates/kuatia-types/src/canonical.rs`), so the same reversal of the same
  transfer now hashes differently. `CANONICAL_VERSION` stays 6, because the
  format did not change, and a compaction already carried a marker, so the shape
  is not new.
* A caller that recorded the id of a reversal and recomputes it from the
  original will not reproduce it.
* The turnover figures of any ledger that holds a reversal change on the next
  read. A cache point written before this is stale in its pair and correct in
  its balance, which the audit walk does not check
  ([ADR-0031](0031-the-audit-walk.md) verifies the balance column alone).

## Links

* Repairs the claim of [ADR-0026](0026-the-turnover-of-an-account.md), which
  stands as written.
* Uses the marker precedent of
  [ADR-0021](0021-compaction-of-an-accounts-live-postings.md).
* Keeps the identity of
  [ADR-0035](0035-an-amount-carries-its-direction.md): the two totals point
  opposite ways and their sum is the balance.
* Found by a benchmark run, which is the second defect one has surfaced. See
  [performance.md](../performance.md).
