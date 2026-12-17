# A Bitcoin exchange

A desk that takes dollars and coin from clients, posts fiat to a liquidity
provider, keeps coin split between a hot wallet and cold storage, and pays both
back out again.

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

`fees` sits on its own unbounded account, because it only ever receives.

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
13. **Read the books.** Custody per account, claims per client, each boundary on
    its own side, and the turnover of the hot wallet: it rests at 0.02 BTC, it
    took in 0.15 BTC, and it paid out 0.13 BTC.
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

The status of that deposit is the balance of the pending account, which is the
general rule of [pending states](../pending-states.md): the ledger has one state,
so a workflow state is value parked in an account you control.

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
and only the name against it changed. Alice is debited twice in USD, and resolve
aggregates that into one net debit of 2,412.00 before it selects a posting, so
the fee costs one selection pass rather than two.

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
short would show custody below claims, and the program asserts the coin side
rather than printing it, so a modelling mistake fails the run.

The ledger will not answer either figure. A sum across accounts has no shard key
and its cost grows with the ledger, so every read the library offers is bounded
by one account ([ADR-0023](../adr/0023-every-read-is-account-scoped.md)). The
program adds the per-account reads itself, which is where a figure like this
belongs: in the application, or in a read model built off the event stream.

## The program

```rust
{{#include ../../crates/kuatia/examples/exchange.rs}}
```

## Scoping the flows with books

The program puts every entry in the default book. A real desk often wants the
deposit and withdrawal flow kept apart from the trading flow, so a bug in one
cannot reach the accounts of the other. That is what a
[`Book`](../glossary.md#book) is for: it gates which accounts and which assets may
take part in a transfer.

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
