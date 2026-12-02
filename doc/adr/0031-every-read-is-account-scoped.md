# Every read is account scoped: no aggregate crosses accounts

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-02
* Targeted modules: `kuatia-storage` (`PostingStore`), `kuatia-storage-sql`
  (`posting`), `kuatia` (`ledger::balance`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

The asset registry (ADR-0030) gave a caller the asset list a trial balance needs to iterate, and the roadmap had wanted one since 0.2.0. It was built: `Ledger::trial_balance(asset)` over a new `PostingStore::live_balances(asset)`, one grouped aggregate per asset over the live set, returning every account holding it.

The read is keyed by an asset. Every other read on the ledger is keyed by an account: `live_balance(account, asset)`, `get_postings_by_account(id, sub, ..)`, and `PostingQuery.account`, which is a plain `i64` and not an option. The trial balance was the first read that asked the store a question no account bounds.

Its cost shows why that matters. The only index on the live table is `idx_live_owner(owner, subaccount, asset)`, so a filter on `asset` alone cannot seek it. Measured on a populated SQLite database:

```
SCAN live_postings USING COVERING INDEX idx_live_owner      -- live_balances(asset)
SEARCH live_postings USING COVERING INDEX idx_live_owner    -- live_balance(account, asset)
        (owner=? AND subaccount=? AND asset=?)
```

One read reads the whole live set, including the postings of every other asset. The other seeks. An index starting with `asset` would fix the second half of that, which is what made the question worth asking rather than answering with a migration.

## Decision Drivers

* An account-scoped read can be routed to the shard that holds the account. A cross-account aggregate has to fan out to every shard, so having one in the public API forecloses splitting the store later.
* A read's cost should be bounded by one account's data. A cross-account aggregate has no bound: it gets slower every day the ledger runs, in the hot path of whatever asked for it.
* Aggregating across accounts is reporting, and reporting can be cached, scheduled and denormalized off the event stream (ADR-0010). Inside the ledger it can do none of those things and runs against the write path's tables.
* An exact aggregate in the database is permitted (ADR-0024), so the rule cannot come from arithmetic safety. This is about which questions the store answers, not how it adds up.

## Considered Options

#### Keep it, and add an asset-first index

A migration adding `(asset, owner, subaccount)` turns the scan into a range seek.

**Pros:**

* Good, because the measured cost problem goes away, and the trial balance is a feature a ledger is expected to have.

**Cons:**

* Bad, because it fixes only the cost. The fan-out across shards and the coupling to the write path's tables are unchanged.
* Bad, because it adds an index to the hottest table in the system to serve a read nothing on the commit path makes.

#### Keep it behind a feature flag or a documented warning

**Pros:**

* Good, because a caller who has measured their own ledger can opt in.

**Cons:**

* Bad, because a published method is a published method: it will be called, and the cost lands on whoever called it rather than whoever enabled it.

#### No read aggregates value across accounts (chosen)

**Pros:**

* Good, because every read keeps a shard key, so the store can be split by account without changing the API.
* Good, because a read's cost stays proportional to one account, which is the only bound that does not grow with the ledger.
* Good, because it is one rule that answers the next proposal of this shape without re-deriving the argument.

**Cons:**

* Bad, because a trial balance, a balance sheet and a P&L are the reports an accounting system is asked for, and the library now answers none of them.
* Bad, because an application that wants one has to enumerate its own accounts, and only it knows that list.

## Decision Outcome

Chosen option: **no read aggregates value across accounts**. `Ledger::trial_balance` and `PostingStore::live_balances` are removed before 0.4.0 is tagged, so neither was ever published.

The line is about aggregating value, not about touching more than one row:

| Shape | Allowed | Why |
|---|---|---|
| `balance`, `balance_exact`, `balance_as_of`, `balances`, `holdings` | yes | Each is bounded by one account. `holdings` loops the asset registry, which is small and bounded, for one account. |
| `live_balance(account, asset)` | yes | The one aggregate in the store, bounded by an account and seeking its index. |
| An aggregate keyed by asset, book, flag or time | no | No shard key, and the cost grows with the ledger. |
| `list_accounts`, `query_transfers` with `account: None` | yes, as they are | They enumerate rows without folding value, and the transfer query is paginated. Pre-existing; this ADR does not widen them. |
| `list_assets`, `list_books`, `get_asset_by_code` | yes | Definitions, not value. |
| `expire_due(now)` | yes | It walks holds the ledger created as subaccounts of their destinations (ADR-0014), settling each through `void`. It reads no aggregate. |

Per-asset conservation is still tested, from per-account reads over the accounts a test creates, which is the same invariant and fails the same way if a row goes missing.

### Positive Consequences

* Every read in the public API carries an account, so the store can be sharded on it.
* The hot live table needs no second index, and no read scans it.
* The next cross-account report has an answer to point at instead of an argument to repeat.

### Negative Consequences

* The library answers no cross-account question, so a trial balance, a balance sheet and a P&L are all the application's to build.
* An application building one enumerates accounts itself and pays a read per account. That is the cost this ADR moves rather than removes, and it moves it somewhere it can be cached.
* The roadmap item that asked for a trial balance is closed as ruled out rather than done, after the feature was built and removed.

## Links

* The asset registry that unblocked the trial balance: [ADR-0030](0030-assets-named-by-code.md).
* Exact aggregation is permitted and is not what this restricts: [ADR-0024](0024-native-money-columns.md).
* Where a cross-account report belongs instead: the derived event stream, [ADR-0010](0010-event-stream-vs-transfer-log.md).
* Holds as subaccounts, which is why the expiry sweep is account scoped: [ADR-0014](0014-inflight-holds-via-holding-accounts.md).
* Conservation per asset, the invariant the removed test checked: [ADR-0001](0001-modified-utxo-signed-postings.md).
