# A Bitcoin exchange

A desk that takes dollars and coin from clients. It posts fiat to a liquidity
provider, and it keeps coin split between a hot wallet and cold storage. It pays
both back out again.

[How double entry works](../double-entry.md) explains the rule this chapter
applies, and tabulates every flow an exchange runs.

## Two questions, two trees

An exchange has to answer two questions about the same coin, and they are not the
same question.

- **Where does the value sit?** In the bank, with a liquidity provider, in the
  hot wallet, in cold storage.
- **Who is owed it?** A client balance is a claim on the exchange. It moves when
  clients trade, even though no coin does.

So the accounts form two trees.

| Tree | Accounts | Flags | What it answers |
|---|---|---|---|
| Custody | `fiat_vault`, `lp_fiat`, `hot_wallet`, `cold_wallet`, `pending_deposits` | `DEBIT_MUST_NOT_EXCEED_CREDIT` | Where the value is. None of them can move out more than it holds |
| Claims | `alice`, `bob` | floored and `CREDIT_NORMAL` | What the exchange owes. A claim is stated as a positive figure on its own side |
| Boundaries | `bank`, `chain`, `claims` | none | Where value enters and leaves. Each carries the mirror of what the ledger holds, so each must be allowed to go negative |
| The desk | `market` | none | What the desk itself is long or short, per asset, when it quotes against its own book. It is not a boundary, and the `exchange` program does not use it. See [A dealer trade faces the desk](#a-dealer-trade-faces-the-desk) |

`fees` sits on its own unbounded account, because it only ever receives.

`market` carries no flag for the same reason a boundary carries none: a quote
takes either side, so the account must be able to hold either. The role is the
opposite one. A boundary holds the mirror of what the ledger holds, and nobody
is answerable for it. The market account holds a real position, and the desk is
answerable for it, so the solvency report below must never count it as outside
the ledger.

## The desk, as a diagram

A circle is a boundary account, and a box is an account the desk owns. The
number on an edge is the step it belongs to in the run below.

```mermaid
graph LR
    bank(("bank"))
    chain(("chain"))
    claims(("claims"))

    subgraph "Custody: where the value sits"
        vault["fiat_vault"]
        lp["lp_fiat"]
        pending["pending_deposits"]
        hot["hot_wallet"]
        cold["cold_wallet"]
    end

    subgraph "Claims: what the desk owes"
        alice["alice"]
        bob["bob"]
        fees["fees"]
    end

    bank -->|"2, 3: capital and the wire"| vault
    vault -->|"4: post to the LP"| lp
    chain -->|"5: coin seen"| pending
    pending -->|"6: confirmed"| hot
    hot -->|"7: sweep"| cold
    cold -->|"11: top up"| hot
    claims -->|"3: the claim on the wire"| alice
    claims -->|"6: the claim on the coin"| bob
    alice -->|"8: 2400.00 USD"| bob
    bob -->|"8: 0.04 BTC"| alice
    alice -->|"8: the fee"| fees
    alice -->|"9: claim extinguished"| claims
    vault -->|"9: cash out"| bank
    bob -->|"12: claim extinguished"| claims
    hot -->|"12: coin out"| chain
```

Each tree is funded from its own boundary, and that is the whole shape. An entry
that crosses the two trees is value that crosses the building. An entry inside
one tree moves nothing across it.

## Step by step

The program commits these entries in this order, and every figure is one it
prints.

1. **Register the assets, then open the accounts.** `USD` has two decimals and
   `BTC` has eight, so `"5000.00"` and `"0.1"` parse against the asset and carry
   no decimal count of their own.
2. **Working capital in.** `bank -> fiat_vault`, 100,000.00 USD. One movement,
   because the desk owes this money to nobody.
3. **Alice wires 5,000.00 USD.** `bank -> fiat_vault` and `claims -> alice`, in
   one entry. The cash arrives and the obligation is taken on together.
4. **Post 40,000.00 USD to the liquidity provider.** `fiat_vault -> lp_fiat`.
   The money changes place and not amount, so no claim moves. The vault reads
   65,000.00 USD now, and Alice is still owed 5,000.00 USD.
5. **Bob's 0.1 BTC appears on-chain.** `chain -> pending_deposits`. No claim is
   issued, because the coin is not final.
6. **The deposit confirms.** `pending_deposits -> hot_wallet` and
   `claims -> bob`. Bob is owed 0.1 BTC from here on.
7. **Sweep 0.08 BTC to cold storage.** `hot_wallet -> cold_wallet`. Bob is owed
   the whole 0.1 BTC wherever the desk keeps it.
8. **Alice buys 0.04 BTC from Bob.** `alice -> bob` 2,400.00 USD,
   `alice -> fees` 12.00 USD, and `bob -> alice` 0.04 BTC. Every movement is in
   the claims tree, and no coin moves.
9. **Alice withdraws 500.00 USD.** `alice -> claims` and `fiat_vault -> bank`.
   The claim stops and the cash leaves, in one entry.
10. **Bob asks for 0.05 BTC, and the hot wallet holds 0.02.** The ledger refuses
    the entry with `insufficient funds: available 0.02000000 BTC, requested
    0.05000000 BTC`, before anything reaches the chain.
11. **Top the hot wallet up.** `cold_wallet -> hot_wallet`, 0.05 BTC.
12. **The same withdrawal commits.** `bob -> claims` and `hot_wallet -> chain`,
    0.05 BTC.
13. **Read the books.** Custody per account, claims per client, and each
    boundary on its own side. The turnover of the hot wallet comes last: it
    rests at 0.02 BTC, it took in 0.15 BTC, and it paid out 0.13 BTC.
14. **Compare the trees, then sum every account.** BTC held equals BTC owed. USD
    held is 104,500.00 against 4,500.00 owed, and the difference is the capital
    of step 2. Each asset sums to zero across every account, because each entry
    conserved it.

The sections below take the three entry shapes out of that list and explain each
one.

## A client deposit is one entry with two movements

This is the part worth slowing down for. When Alice wires $5,000, two things
become true at once: the cash is in the exchange's bank account, **and** the
exchange owes Alice $5,000. Both are credits, so both need a debit facing them,
and each debit comes from its own boundary.

```rust
let alice_in = TransferBuilder::new()
    .transfer(BANK, FIAT_VAULT, ("5000.00", &usd))
    .transfer(CLAIMS, ALICE, ("5000.00", &usd))
    .reference("alice-deposit")
    .build()?;
ledger.commit(alice_in).await?;
```

Half of that entry would be a lie in either direction. Record only the cash and
the exchange has money it does not owe anyone. Record only the claim and it owes
money it never received. One transfer cannot express it; a compound one can, and
it commits atomically or not at all.

A coin deposit is the same shape, in two steps. Coin seen on-chain and not yet
confirmed lands in a pending account, and no claim is issued:

```rust
ledger.transfer(CHAIN, PENDING_DEPOSITS, ("0.1", &btc), "bob-deposit-seen").await?;
```

A reorg sends it back out with `PENDING_DEPOSITS -> CHAIN`, and no client balance
was ever touched. On confirmation the coin joins the float and the obligation is
taken on:

```rust
let bob_in = TransferBuilder::new()
    .transfer(PENDING_DEPOSITS, HOT_WALLET, ("0.1", &btc))
    .transfer(CLAIMS, BOB, ("0.1", &btc))
    .reference("bob-deposit-confirmed")
    .build()?;
```

The status of that deposit is the balance of the pending account. That is the
general rule of [pending states](../pending-states.md). The ledger has one
state, so a workflow state is value parked in an account you control.

## A custody move touches no claim

Posting fiat to the liquidity provider, and sweeping coin to cold storage, are
the same kind of entry: one movement, inside the custody tree.

```rust
ledger.transfer(FIAT_VAULT, LP_FIAT, ("40000.00", &usd), "post-to-lp").await?;
ledger.transfer(HOT_WALLET, COLD_WALLET, ("0.08", &btc), "sweep-to-cold").await?;
```

Nobody's balance changed, so the claims tree stays out of it. Bob is owed his
whole 0.1 BTC wherever it is kept.

## A trade moves no coin

Alice buying 0.04 BTC from Bob is three movements, and every one of them is in
the claims tree:

```rust
let trade = TransferBuilder::new()
    .transfer(ALICE, BOB, ("2400.00", &usd))
    .transfer(ALICE, FEES, ("12.00", &usd))
    .transfer(BOB, ALICE, ("0.04", &btc))
    .reference("alice-buys-btc")
    .build()?;
```

Not one satoshi leaves the hot wallet. The exchange holds the coin either way,
and only the name against it changed. Alice is debited twice in USD. Resolve
aggregates that into one net debit of 2,412.00 before it selects a posting, so
the fee costs one selection pass and not two.

## A dealer trade faces the desk

The trade above is a match. Alice buys from Bob, and the desk is not a party to
it. An order book runs that way.

A dealer desk runs the other way. The desk quotes a rate, the client takes it,
and the desk is the counterparty on both sides. Nobody matches anybody, so the
entry needs an account that stands for the desk's own book, and `market` is it.

The `fx_desk` program runs this one, and the `exchange` program above runs the
match. Alice buys 0.04 BTC at the quoted $60,000, with a 0.5 percent fee taken
on each leg:

```rust
let quote = TransferBuilder::new()
    .transfer(ALICE, MARKET, ("2400.00", &usd))
    .transfer(MARKET, ALICE, ("0.04", &btc))
    .transfer(ALICE, FEES, ("12.00", &usd))
    .transfer(MARKET, FEES, ("0.0002", &btc))
    .reference("alice-takes-the-quote")
    .build()?;
```

Four movements, and each one names the account it debits and the account it
credits:

| Asset | Debited | Credited | Amount |
|---|---|---|---|
| USD | `alice` | `market` | 2,400.00 |
| USD | `alice` | `fees` | 12.00 |
| BTC | `market` | `alice` | 0.04 |
| BTC | `market` | `fees` | 0.0002 |

**One entry, and it balances twice.** Conservation is per asset, so the USD
movements sum to nothing and the BTC movements sum to nothing, independently of
each other. Nothing checks the 2,400.00 against the 0.04. The rate is the
caller's arithmetic, and a transposed one commits cleanly.

That per-asset rule is what makes the trade a single entry. An `Amount` holds
one asset, so a movement cannot cross assets, and the restriction sits on the
movement rather than on the entry. A ledger that put it on the entry instead
would need two entries and something to hold them together. [The
comparison](../comparison.md) sets the three designs side by side.

Still no coin moves. The desk held it before the trade and holds it after, in
the same hot wallet, so the custody tree stays out of the entry exactly as it
does for a match.

What changed is who carries the risk. After a match the desk is flat, because
one client gained what the other lost. After a quote the desk is long and short
at once, and the `market` balance per asset is that position:

```text
  alice   0.00 USD Cr  0.04000000 BTC Cr
  market  2400.00 USD Cr  0.04020000 BTC Dr
  fees    12.00 USD Cr  0.00020000 BTC Cr
```

The market account is short the whole 0.0402 and not the 0.04 Alice bought,
because the desk funds the coin leg of the fee as well. The 0.0002 sits on
`fees`, which is a different account and the same business.

Run it with `cargo run -p kuatia --example fx_desk`. The
[runnable programs](runnable.md) chapter carries the source.

## A withdrawal is the deposit in reverse

The claim is extinguished and the value leaves, in one entry:

```rust
let alice_out = TransferBuilder::new()
    .transfer(ALICE, CLAIMS, ("500.00", &usd))
    .transfer(FIAT_VAULT, BANK, ("500.00", &usd))
    .reference("alice-withdrawal")
    .build()?;
```

Bob's coin withdrawal is where the custody floor earns its place. He asks for
0.05 BTC and the hot wallet holds 0.02, so the entry is refused:

```text
refused: insufficient funds: available 0.02000000 BTC, requested 0.05000000 BTC
```

That is the operational failure a desk actually has, and the ledger catches it
before anything is broadcast. A top-up from cold storage, and the same entry
lands.

## Solvency: the two trees compared

The closing report sums the custody tree against the claims tree:

```text
Solvency, custody against claims:
  BTC held 0.05000000 BTC, owed 0.05000000 BTC
  USD held 104500.00 USD, owed 4500.00 USD
    the difference is our own capital: 100000.00 USD
```

Every coin a client is owed is a coin the exchange holds. The fiat surplus is the
working capital the exchange put in itself, which nobody is owed. A desk that was
short would show custody below claims. The program asserts the coin side and
does not print it, so a modelling mistake fails the run.

The ledger will not answer either figure. A sum across accounts has no shard
key, and its cost grows with the ledger. So every read the library offers is
bounded by one account ([ADR-0020](../adr/0020-every-read-is-account-scoped.md)).
The program adds the per-account reads itself. A figure like this belongs there:
in the application, or in a read model built off the event stream.

## The program

```rust
{{#include ../../crates/kuatia/examples/exchange.rs}}
```

## Scope the flows with a book

The program puts every entry in the default book. A real desk often keeps the
deposit and withdrawal flow apart from the trading flow. A bug in one then
cannot reach the accounts of the other. That is what a
[`Book`](../glossary.md#book) is for: it gates which accounts and which assets
can take part in a transfer.

```rust
let deposits = BookBuilder::new("deposits")
    .allow_asset(&usd)
    .allow_asset(&btc)
    .allow_account(BANK)
    .allow_account(CHAIN)
    .allow_account(CLAIMS)
    .allow_flags(AccountFlags::USER_0) // the client wallets
    .build();

let trading = BookBuilder::new("trading")
    .allow_asset(&usd)
    .allow_asset(&btc)
    .allow_account(FEES)
    .allow_flags(AccountFlags::USER_0)
    .build();
```

Each transfer then names its book with `.book(deposits.id)`, and validation
refuses an account or an asset the book does not list. Note what that buys here:
the trading book lists no custody account at all, so a trade physically cannot
move coin. A `Book` gates participation and nothing else. It is not a balance
partition and it is not the accounting journal. See the
[glossary](../glossary.md#book) for the model, and
[accounting-mapping](../accounting-mapping.md#where-book-fits-and-doesnt) for what
it is not.
