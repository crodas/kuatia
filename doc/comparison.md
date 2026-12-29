# Kuatia beside TigerBeetle and Formance

Three ledgers that solve overlapping problems, set side by side on the one
question a reader asks first: where does each debit land, and what holds an
entry together.

Every claim about another system carries the URL it came from and the version
it describes. Every claim about Kuatia carries the file path. A claim with
neither is removed rather than updated, because a comparison rots faster than
any other document.

| Source | Read on | For |
|---|---|---|
| [TigerBeetle, currency exchange](https://docs.tigerbeetle.com/coding/recipes/currency-exchange/) | 2026-12-19 | The four accounts, the linked pair and the fee leg |
| [TigerBeetle, data modeling](https://docs.tigerbeetle.com/coding/data-modeling/) | 2026-12-19 | What the application must model itself |
| [TigerBeetle, clients](https://docs.tigerbeetle.com/coding/clients/) | 2026-12-19 | The seven client libraries |
| [TigerBeetle, requests](https://docs.tigerbeetle.com/coding/requests/) | 2026-12-19 | The batch size per operation |
| [The `tigerbeetle` crate](https://crates.io/crates/tigerbeetle) | 2026-12-19 | The official Rust client, at 0.18.1 |
| [Formance ledger, v3.2](https://docs.formance.com/ledger/) | 2026-12-19 | The current version |
| [Formance, quick start](https://docs.formance.com/v3.2/modules/ledger/quick-start) | 2026-12-19 | The steps to a first transaction |
| [Formance, assets](https://docs.formance.com/v3.2/modules/ledger/core-concepts/assets) | 2026-12-19 | One account holds many assets, and a conversion is explicit |

## The same trade, three ways

A client converts one currency into another, and the desk takes a fee. The
figures below are each system's own.

### TigerBeetle

Two transfers, linked, because a transfer may not cross a `ledger` and a
`ledger` is the currency. The liquidity provider owns one account per currency,
because no single account may hold both.

| Ledger | Debit account | Credit account | Amount | `flags.linked` |
|---|---|---|---|---|
| USD | `A1`, the client | `L1`, the source liquidity | 10000 | true |
| USD | `A1`, the client | `L1`, the source liquidity | 10, the fee | true |
| INR | `L2`, the destination liquidity | `A2`, the client | 824214 | false |

The chain is the atomicity. Every transfer in it succeeds, or every one fails.

### Formance

One transaction, two `send` statements, and the spread as a further send into a
revenue account.

```text
send [USD/2 5000000] (
  source = @client:usd:available
  destination = @fx:settlement
)
send [EUR/2 4600000] (
  source = @fx:liquidity
  destination = @client:eur:available
)
```

The liquidity account is allowed an unbounded overdraft, so the desk quotes
with no pre-funding. One account can hold many assets, and a conversion between
two of them is still an explicit second movement.

### Kuatia

One transfer of four movements, from
[`crates/kuatia/examples/fx_desk.rs`](examples/runnable.md#a-dealer-desk).

```rust
let quote = TransferBuilder::new()
    .transfer(ALICE, MARKET, ("2400.00", &usd))
    .transfer(MARKET, ALICE, ("0.04", &btc))
    .transfer(ALICE, FEES, ("12.00", &usd))
    .transfer(MARKET, FEES, ("0.0002", &btc))
    .reference("alice-takes-the-quote")
    .build()?;
```

| Asset | Debited | Credited | Amount |
|---|---|---|---|
| USD | `alice` | `market` | 2,400.00 |
| USD | `alice` | `fees` | 12.00 |
| BTC | `market` | `alice` | 0.04 |
| BTC | `market` | `fees` | 0.0002 |

The entry balances twice. Conservation is bucketed by asset
(`crates/kuatia-core/src/conservation.rs`), so the dollars sum to nothing and the
coin sums to nothing, independently of each other.

## Where each one forbids a cross-currency leg

All three stop one leg from mixing two currencies, and each puts the stop in a
different place. That one difference decides the shape of every entry above.

| Question | TigerBeetle | Formance | Kuatia |
|---|---|---|---|
| What forbids a cross-currency leg | The transfer. Two accounts of different `ledger` cannot face each other | Nothing forbids it. A conversion is a second `send`, by convention | The movement. An `Amount` holds one asset (`crates/kuatia-types/src/amount.rs:89`), so a leg is single-asset by type |
| What holds the legs together | The `linked` flag, over two transfer ids | The transaction, over two sends | The transfer, over n movements, and per-asset conservation |
| What the idempotency key covers | Each transfer separately, by the id the caller mints | The transaction, by the idempotency header | The whole entry, by the content address of every movement in it |
| What the liquidity account is | One account per currency, owned by the provider | One account, allowed an unbounded overdraft | One account with no flag, which may hold either side |
| Where the rate lives | In the application. The ledger stores two amounts | In the script or its variables | In the caller. The ledger stores two movements |
| What proves the trade balanced | The chain applied | The transaction committed | Two per-asset sums, each zero, checked before the transaction opens |

**No ledger of the three validates a rate.** The 2,400.00 against the 0.04 is
the caller's arithmetic in every one of them, and a transposed rate commits
cleanly in all three. Kuatia owns the remainder rule of a split
(`crates/kuatia-core/src/allocate.rs`, [ADR-0033](adr/0033-an-exact-split-by-weight.md))
and owns nothing about a conversion, because a conversion has no remainder to
divide.

## The first transaction

| | TigerBeetle | Formance | Kuatia |
|---|---|---|---|
| Steps before the first write | Three: format a data file, start a replica, open a client | Three: run the service, create a ledger, then send | One: add the crate |
| Is a server needed | Yes, a cluster | Yes, a service and a PostgreSQL | No. `InMemoryStore` is the default, and a file is one line |
| Is an account created first | Yes, explicitly, with an id the caller mints | No. The ledger creates one on first use | Yes, explicitly, and with the bound that decides what it may do |
| What the caller supplies | The id, the `ledger` partition, the `code` and the flags | The asset string, with the scale inside it | The reference. The id is minted and the asset is registered once |
| Where the scale lives | Nowhere. The application maps the smallest unit to 1 | In the asset string, as `USD/2` | On the `Asset` registry row, immutable once written ([ADR-0017](adr/0017-amount-carries-its-asset.md)) |
| What classifies an account | The `code` field, a user-defined enum of the account category | The address namespace, by convention | Nothing. No class, and no normal side either ([ADR-0040](adr/0040-the-ledger-records-no-normal-side.md)) |
| What a mistake costs at compile time | Nothing. Every field is an integer | Nothing. The script is text | A type error. An account, an asset and an amount are each their own type |

The TigerBeetle reference states plainly what it leaves to the application: an
id strategy, the ledger metadata, the chart of accounts through `code`, and the
whole of the fractional semantics. "Asset Scales Cannot Be Easily Changed" is
its own warning in that document.

## Where each one leads

**TigerBeetle leads on the write path.** A fixed 128-byte record, up to 8189
events in one write request, and a balancing amount decided inside the
transaction. Kuatia resolves before the transaction opens, which is why a
balancing movement stays deferred. Its batch is 128 transfers
(`crates/kuatia/src/ledger/commit.rs:696`).

**Formance leads on expressing an entry.** Numscript states a split, a priority
source and a remainder in one declarative block, and a service in any language
can send it over HTTP. Kuatia has a split (`allocate`) and no priority source: a
caller that wants to spend a coupon before a balance writes one movement per
source and decides the order itself.

**Kuatia leads on the entry as a record.** A `PostingId` names the transfer that
made it, `canonical_version` names the preimage that hashed the row, and
[`verify`](verify.md) re-checks both. Neither reference records an entry at all:
TigerBeetle keeps counters on the account, and Formance keeps two volumes per
asset. Kuatia also answers a [turnover](accounts.md), which is a figure neither
of them derives.

**Kuatia leads on the cost of trying it.** One dependency, no server, and a
first program of about thirty lines that a compiler checks. All three have an
official Rust client or are one: the `tigerbeetle` crate is published by the
TigerBeetle maintainers, so the difference in that column is the cluster behind
it and not the language in front of it.

## What this page does not compare

Throughput, durability and operational maturity. TigerBeetle is a replicated
database with a deterministic simulator behind it, Formance is a hosted service
with a product around it, and Kuatia is a library with one machine's figures in
[performance](performance.md). Those are different categories of claim, and
putting them in one table would flatter the library.
