# A store read answers a set, never one key

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-18
* Targeted modules: `kuatia-storage` (`store`, `tx`, `mem_store`),
  `kuatia-storage-sql`, `kuatia` (`ledger`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

One commit read the same accounts three times. Resolution read one per leg,
pinning the snapshots read them again, and validation's loader read them a third
time. A plain `transfer(a, b, amount)` therefore paid four account reads where
one would do, and each is a round trip.

The per-leg read sat two lines from a call to the batched read. That is the
shape of the problem rather than an oversight: the trait offered a singular read
beside a plural for three of its reads, so inside a loop the singular was always
the nearer thing to reach for. Worse, the plural of two of them was a provided
default that looped the singular, so a backend could satisfy the set form
without ever answering a set.

Fixing the one call site would have left all of that in place.

## Decision Drivers

* A caller must not be able to write an N+1 against this trait by reaching for
  the obvious method.
* A backend must not be able to answer a set by looping, silently.
* A caller that genuinely wants one key must stay readable.
* The content address must not move. The account snapshots of an envelope are
  built from these rows and hashed.

## Considered Options

#### Batch the one call site that was found

**Pros:**

* Good, because it is a few lines and fixes the measured case.

**Cons:**

* Bad, because the singular stays the easier thing to reach for, so the next
  loop writes itself.
* Bad, because the same accounts are still read twice more in the same commit.

#### Drop every singular read, including those with no plural

**Pros:**

* Good, because the rule then has no exceptions to remember.

**Cons:**

* Bad, because `get_book`, `get_transfer`, `get_account_history` and
  `live_posting_count` are called in no loop anywhere, so it is churn across
  both backends and the conformance suite for uniformity alone.

#### Plural-only where a loop exists, and a plural added where one is needed
(chosen)

**Pros:**

* Good, because the N+1 has nowhere to come from on the paths that had one.
* Good, because a backend must now answer a set, so a loop inside one is a
  choice a reader can see rather than a default.

**Cons:**

* Bad, because six public trait methods go, which breaks every implementor.

## Decision Outcome

Chosen option: **the third**.

Dropped, because a plural already existed: `AccountStore::get_account`,
`PostingStore::live_balance`, `LedgerTx::lock_account`. The looping defaults on
`live_balances` and `lock_accounts` went with them, so the in-memory store
answers a set directly now rather than resting on a default.

Added, because these two were read per item on a real path, then dropped in
their singular form: `AssetStore::get_assets` and
`BalanceProjectionStore::get_closest_balance_projections`. A balance read needs
the precision of every asset it reports in, and the batched balance read was
still fetching that one asset at a time inside its own grouped statement. A
cache point is read once per key before every balance, and the commit-time guard
read it per key in a loop.

`get_asset_by_code` stays. A code is a different key, not the singular of the
same one.

Every set read answers in `ids` order with one row per id asked for, and a
repeated id answered twice. An absent id fails the whole read as
`StoreError::NotFound` naming that id, so a caller is never handed a shorter set
and left to work out which is missing. The two reads where absence is ordinary
return a hole in its own slot instead: `live_balances` reads an empty group as
zero, and `get_closest_balance_projections` returns `None`. A caller zips its
key list against the answer, so a short answer would shift every later key onto
the wrong balance.

**The singular lives on `Ledger`, not on `Store`.** `Ledger::get_account` and
`Ledger::asset_by_id` already existed and now wrap the set form, so no public
API was lost. That split is the point: the ergonomic singular is where a caller
asks about one thing, and the storage contract is where a loop would have cost
a round trip.

### The cache-point read needed a different statement

Taking the closest point for one key is an order and a limit. Taking it for a
set is the first row of each partition, so the row number is partitioned by the
key and filtered to one. Both backends have window functions, and the index
`idx_balance_projection_closest` is already ordered to match, so it reads the
index and not the table.

### Positive Consequences

* A commit reads its accounts once. A batch reads them once per transfer rather
  than once per leg of each. An envelope that arrives already resolved reads
  them once too, because the snapshot backfill and the loader share that read.
* The commit-time guard, the audit walk's cache-point check and the
  registered-asset check each read their whole key set in one call.
* `CANONICAL_VERSION` holds at 6 and the golden vector does not move. Resolution
  may fetch a superset of the accounts an envelope references, and the snapshots
  are still filtered to exactly what it references, in that order.
* The conformance suite now pins input order and the absent-id error, which were
  both untested and both already load-bearing.

### Negative Consequences

* Six public trait methods are gone, so every implementor outside this tree
  breaks. The compiler names each one.
* The loader fetches whatever a caller did not already hold. That is a filter
  and not a fallback, so it runs on the ordinary path and not only when
  something is wrong, but it does mean the loader's cost depends on what its
  caller passed.
* `Ledger::assets_by_id` finds a missing asset by asking one at a time, on the
  error path alone. The set read fails whole and does not say which id it could
  not find, and `AssetNotFound` names one asset, so naming one that is in fact
  registered would send a caller to fix the wrong thing.
* **The figures are small.** A control run on the commit before this change put
  a durable commit at 7.11 ms against 6.55 ms here, and every other benchmark
  sat inside the noise. Against a local SQLite file a round trip is a file read.
  The cost this record is about is a round trip against a database over a
  network, which this tree cannot measure, so three tests count the reads
  instead. The fault-injecting store of `crates/kuatia/tests/simulation.rs` is
  the precedent for using a store wrapper as an instrument.

## Links

* Keeps `page_live_postings` as the one unbounded read of
  [ADR-0031](0031-the-audit-walk.md), and the walk's cache-point check now reads
  its whole key set in one call.
* Leaves the account scope of [ADR-0020](0020-every-read-is-account-scoped.md)
  intact: a set read groups one account and one asset per key and folds nothing
  across accounts.
* Leaves the preimage of [ADR-0016](0016-value-date-separate-from-commit-time.md)
  untouched, which is why the content address does not move.
* Carries its figures in [performance.md](../performance.md), and says plainly
  that they understate the claim.
* Does not touch the read [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md)
  made expensive: selection still reads one account's live postings at a time,
  and there is no multi-account posting read.
