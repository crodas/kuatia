# Compaction: fold an account's live postings into one

> Revised by [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md) and
> [ADR-0035](0035-an-amount-carries-its-direction.md). The context below
> describes the signed-posting model, with a negative posting, a minted offset
> and a `movement` verb. An amount carries a direction now and never a sign,
> every account selects before it mints, and `transfer` is the one verb. The
> compaction this record decides is unchanged.

* Status: accepted (amended by ADR-0034 and ADR-0035)
* Authors: C
* Date: 2026-12-08
* Targeted modules: `kuatia-core::compaction`, `kuatia::ledger::compaction`, `kuatia::ledger::balance`, `kuatia-storage::store::PostingStore`
* Associated tickets/PRs: none

## Context and Problem Statement

An account that permits overdraft accumulates live postings that nothing ever consumes.

A deposit is two movements, `movement(external, external, -X)` and `movement(external, to, X)`. The net debit on the boundary account is zero, so pass 2 of resolve never visits it. Pass 1 creates the offset posting directly. A withdrawal creates a positive posting on the same account. Selection consumes positive postings alone, so a negative posting is never a candidate. The live set of that account therefore grows by one row per deposit and one row per withdrawal, and the two signs never cancel.

Every read that sums or lists that set pays for the growth. `live_balance` is one aggregate over all of it, `resolve` loads all of it for an account it debits, and the dashboard draws all of it. The set is also unreadable: an account that received and paid a thousand times states its position in a thousand rows.

The posting model accepted posting selection and change making as the cost of a leg that is never modified. The future-ADR list in `README.md` recorded that nobody had decided what to do about the growth or the dust.

## Decision Drivers

* A boundary account is the hottest account in a ledger. A deposit must not become slower or more likely to fail.
* The money must not move. A fold that changed a balance would be a bug no audit could forgive.
* `commit_envelope` is the only posting write (ADR-0014). A fold must go through it, not around it.
* Every read stays account scoped (ADR-0020), so nothing here can scan for the accounts that need work.
* Exact arithmetic (ADR-0013). A fold sums money, so it sums with checked addition in Rust.

## Considered Options

#### Option 1: Net inside resolve, on every created posting

Whenever an envelope creates a posting for an account that holds live negative postings, consume those postings and create the net. A withdrawal's credit then voids the debt, and a further deposit consolidates it.

**Pros:**

* Good, because the live set of such an account never exceeds one negative posting, with no maintenance of any kind.
* Good, because it needs no new operation and no new vocabulary.

**Cons:**

* Bad, because every transfer that credits a boundary account would consume the same rows. Two concurrent deposits would then race on the double-spend guard, and one would be rejected. An application that deposits in parallel would have to retry a transfer that works today.
* Bad, because the contention lands on the one account a ledger can least afford to serialize.
* Bad, because a credit's created posting merges into the net, so the movement it came from loses the posting that recorded it.

#### Option 2: Compaction as its own entry, run explicitly and lazily

Consume the live set of one `(account, asset)` and create one posting of its net sum, as an ordinary journal entry through the one commit path. A caller runs it. So does the background task the balance projection already spawns from a read, once the live set is past a threshold.

**Pros:**

* Good, because the commit path stays append-only. A deposit is exactly as fast and exactly as likely to succeed as before.
* Good, because the fold is balance neutral by construction: it consumes a set and creates its sum.
* Good, because it needs no new trigger. ADR-0011 already appends a cache point off a read, in a background task, on a lazy volume-based gate.
* Good, because it folds dust with the same code, which closes the future-ADR item on the growth of a live set.
* Good, because a race is harmless. The double-spend guard rejects the fold, nothing is applied, and the next run folds what is left.

**Cons:**

* Bad, because an account with nothing to fold still answers a `COUNT(*)` when the background task runs.
* Bad, because the netted posting has no payer and either sign. Without the marker on its entry it reads as neither change nor an offset position.
* Bad, because the live set is bounded only by how often compaction runs, and not by the model.

#### Option 3: A maintenance sweep over the accounts that need it

A background job finds the fragmented accounts and folds them.

**Pros:**

* Good, because no read and no commit carries any of the cost.

**Cons:**

* Bad, because finding those accounts is a read with no shard key, which ADR-0020 forbids.
* Bad, because nothing in this library starts a timer. `expire_due` takes the clock as a parameter for the same reason.

## Decision Outcome

Chosen option: "Option 2", because it is the only one that leaves the commit path append-only. The concurrency of a boundary account is worth more than an invariant on the number of its postings.

Concretely:

1. **The fold is pure.** `plan_compaction(live, book, limit)` in `kuatia-core::compaction` returns the envelope, or nothing when there are fewer than two postings to fold. A net of zero creates no posting, which leaves an envelope that only consumes. The rows are taken in posting-id order, and `limit` caps one envelope. So a neglected account converges over several runs, and no run builds one unbounded transaction.
2. **The entry is ordinary.** `Ledger::compact(account, asset)` reads the live set and commits the envelope through `commit_envelope`. So a compaction is content addressed, and it is in the journal and the event stream. The freeze and close guards apply to it, and `reverse` undoes it like anything else.
3. **The trigger is the cache's own.** `ProjectionConfig` gains `compaction_threshold` and `compaction_limit`. The background task that a balance read already spawns appends its cache point and then folds, when `live_posting_count` is at the threshold. A threshold of zero leaves compaction to the caller.
4. **The count is a count.** `PostingStore::live_posting_count` is one `COUNT(*)` over the live index. It counts rows and not money, which ADR-0013 permits.
5. **The marker is reserved.** `COMPACTION_KEY` on the envelope metadata says the entry is the ledger's own. The dashboard reads it and labels that posting netted.

### Positive Consequences

* A balance read, a resolve and an account page of a boundary account all cost what the account holds, not what it has done.
* A compaction cannot move money. The created posting is the sum of the consumed ones, and the conservation rule in validation checks that again.
* A failure is free. Both halves of the background task are logged and dropped, and the next read tries again.

### Negative Consequences

* Nothing bounds the live set on its own. An account that is never read and never compacted grows as it did before.
* A compaction is an entry in the journal, so a reader of the transfer log sees entries that moved no money. The marker is what tells them apart.
* The background task answers one `COUNT(*)` per run for an account with nothing to fold.
* A posting id is not stable across a compaction. A caller holding one must expect it to be spent, which was already true of any posting.

## Links

* Refines the signed-posting model: posting selection breaks a balance into postings, and this is how they come back together.
* Amends [ADR-0011](0011-cached-balance-projection.md): the background task a read spawns also compacts.
* Follows [ADR-0014](0014-one-live-set-no-reservations.md). The fold writes through the atomic commit, so a partial void is a spend and a reissue. `Live | Spent` still holds nothing between the two.
* Follows [ADR-0020](0020-every-read-is-account-scoped.md): compaction names one account and one asset.
* Closes the future-ADR item on the growth of a live set, listed in [README.md](README.md). Renumbering has moved it since.
