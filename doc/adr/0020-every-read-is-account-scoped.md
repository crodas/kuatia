# Every read is account scoped: no aggregate crosses accounts

> Revised by [ADR-0036](0036-a-store-read-answers-a-set.md). `live_balance` is
> `live_balances` now, a batched read over many `(account, asset)` keys, so the
> removal this record states is no longer true of that name. The rule itself
> holds: every read is bounded by one account.

* Status: accepted (amended by ADR-0036)
* Authors: Cesar Rodas
* Date: 2026-12-02
* Targeted modules: `kuatia-storage` (`PostingStore`), `kuatia-storage-sql`
  (`posting`), `kuatia` (`ledger::balance`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

The asset registry (ADR-0019) gave a caller the list of assets that a trial
balance walks. The roadmap had asked for a trial balance since 0.2.0.

So someone built it: `Ledger::trial_balance(asset)` over a new
`PostingStore::live_balances(asset)`. That is one grouped aggregate per asset
over the live set, and it returns every account that holds the asset.

That read is keyed by an asset. Every other read on the ledger is keyed by an
account. Those are `live_balance(account, asset)`,
`get_postings_by_account(id, sub, ..)`, and `PostingQuery.account`, which is a
plain `i64` and not an option.

So the trial balance was the first read to ask the store a question that no
account bounds.

Its cost shows why that matters. The live table has one index,
`idx_live_owner(owner, subaccount, asset)`. A filter on `asset` alone cannot
seek that index. Here is the measurement on a populated SQLite database:

```
SCAN live_postings USING COVERING INDEX idx_live_owner      -- live_balances(asset)
SEARCH live_postings USING COVERING INDEX idx_live_owner    -- live_balance(account, asset)
        (owner=? AND subaccount=? AND asset=?)
```

One read reads the whole live set, and that covers the postings of every other
asset. The other read seeks. An index that starts with `asset` would fix the
second half of that. So the question was worth a review, rather than an answer
by migration.

## Decision Drivers

* A read with an account scope can go to the shard that holds the account. An
  aggregate across accounts must fan out to every shard. So one of those in the
  public API closes off a later split of the store.
* The data of one account must bound the cost of a read. An aggregate across
  accounts has no bound. It gets slower every day the ledger runs, in the hot
  path of whatever asked for it.
* An aggregate across accounts is a report. A report can sit in a cache, run on
  a schedule, and take a denormalized shape off the event stream (ADR-0005).
  Inside the ledger it can do none of those, and it runs against the tables of
  the write path.
* The database can hold an exact aggregate (ADR-0013), so this rule does not
  come from the safety of the arithmetic. It is about which questions the store
  answers, and not about how the store adds up.

## Considered Options

#### Keep it, and add an asset-first index

A migration that adds `(asset, owner, subaccount)` turns the scan into a range
seek.

**Pros:**

* Good, because the cost problem in the measurement goes away. A trial balance
  is also a feature that a reader expects a ledger to have.

**Cons:**

* Bad, because it fixes the cost alone. The fan-out across shards does not
  change, and the read still depends on the tables of the write path.
* Bad, because it adds an index to the hottest table in the system. That index
  serves one read, and nothing on the commit path makes that read.

#### Keep it behind a feature flag or a documented warning

**Pros:**

* Good, because a caller that measured its own ledger can choose to use it.

**Cons:**

* Bad, because a published method is a published method. Something calls it, and
  the cost lands on the caller rather than on whoever turned it on.

#### No read aggregates value across accounts (chosen)

**Pros:**

* Good, because every read keeps a shard key. So a split of the store by account
  needs no change to the API.
* Good, because the cost of a read stays proportional to one account. That is
  the only bound which does not grow with the ledger.
* Good, because it is one rule. It answers the next proposal of this shape, and
  nobody has to derive the argument again.

**Cons:**

* Bad, because a trial balance, a balance sheet and a profit-and-loss statement
  are the reports that a user asks an accounting system for. The library now
  answers none of them.
* Bad, because an application that wants one must enumerate its own accounts. It
  alone knows that list.

## Decision Outcome

Chosen option: **no read aggregates value across accounts**. This change removes
`Ledger::trial_balance` and `PostingStore::live_balances` before the 0.4.0 tag,
so nothing ever published either one.

The line is about an aggregate over value. It is not about a read that touches
more than one row:

| Shape | Allowed | Why |
|---|---|---|
| `balance`, `balance_exact`, `balance_as_of`, `balances`, `holdings` | yes | Each is bounded by one account. `holdings` loops the asset registry, which is small and bounded, for one account. |
| `live_balance(account, asset)` | yes | The one aggregate in the store, bounded by an account and seeking its index. |
| An aggregate keyed by asset, book, flag or time | no | No shard key, and the cost grows with the ledger. |
| `list_accounts`, `query_transfers` with `account: None` | yes, as they are | They enumerate rows and fold no value, and the transfer query is paginated. Pre-existing; this ADR does not widen them. |
| `list_assets`, `list_books`, `get_asset_by_code` | yes | Definitions, not value. |
| `expire_due(now)` | yes | It walks holds the ledger created as subaccounts of their destinations (ADR-0008), and it settles each one through `void`. It reads no aggregate. |

A test still checks per-asset conservation. It reads per account, over the
accounts that the test creates. That is the same invariant, and it fails the
same way when a row disappears.

### Positive Consequences

* Every read in the public API carries an account. So a shard key for the store
  is available.
* The hot live table needs no second index, and no read scans it.
* The next request for a cross-account report has an answer to point at. Nobody
  repeats the argument.

### Negative Consequences

* The library answers no question across accounts. So a trial balance, a balance
  sheet and a profit-and-loss statement are all the application's to build.
* An application that builds one enumerates the accounts itself, and it pays one
  read per account. This record moves that cost rather than removes it, and it
  moves the cost somewhere a cache can hold it.
* The roadmap item that asked for a trial balance closes as ruled out, and not
  as done. Someone built the feature and then removed it.

## Links

* The asset registry that opened the way to a trial balance:
  [ADR-0019](0019-assets-named-by-code.md).
* Exact aggregation is permitted and is not what this restricts:
  [ADR-0013](0013-native-money-columns.md).
* Where a cross-account report belongs instead: the derived event stream,
  [ADR-0005](0005-event-stream-vs-transfer-log.md).
* A hold is a subaccount, which is the reason the expiry sweep has an account
  scope: [ADR-0008](0008-inflight-holds-via-holding-accounts.md).
* Conservation per asset, the invariant the removed test checked:
  the signed-posting model.
