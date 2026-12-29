# kuatia

> **kuatia** (kuatiʼa): Guaraní for *paper*, *document*, *writing*.
> A fitting name for a small, append-only ledger library.

Auditable, multi-asset UTXO-style ledger in Rust.

## Overview

kuatia models value as **postings**. A posting is a quantity of one asset on one side of the book, and exactly one account owns it. A `Direction` on its amount says which side the leg stands on, and the magnitude beside it is never negative. Every transfer enforces per-asset conservation, which gives the same safety guarantee as double-entry bookkeeping (`Σ debits = Σ credits`). There is no mutable balance field. A balance is the sum of the live postings of one account in one asset.

It supports **journaling**. A committed transfer is a journal entry. A transfer with several movements is a compound journal entry: one balanced event that touches many accounts. It touches many assets too, because each asset balances on its own. The append-only transfer log is the accounting journal. A replay of that log rebuilds every balance, so the ledger is auditable by construction. See [doc/journaling.md](doc/journaling.md).

```
┌─────────────────────────────────────────────────────┐
│                   kuatia (async)                    │
│                                                     │
│  Intent layer:  TransferBuilder + commit · balance  │
│  Commit path:   resolve → validate → atomic commit  │
│  Composition:   workflow::run_transfers (LIFO)      │
├─────────────────────────────────────────────────────┤
│               kuatia-core (pure)                    │
│                                                     │
│  Types:        Account · Transfer · Posting · Amount│
│  Validation:    validate_and_plan()                 │
│  Hashing:       double-SHA256, content-addressed    │
│  Selection:     greedy posting selection            │
└─────────────────────────────────────────────────────┘
```

## The UTXO model

Postings hold the value, and nothing else does. A posting is created one time, consumed at most one time, and never modified. An entry names the exact postings it consumes and the exact postings it creates, so the entry carries its own proof: per-asset conservation is checkable from that content alone, and no balance read takes part in it.

A posting never moves between accounts. An entry consumes the postings of the payer, and it creates new postings for the payee. Value moves because one row leaves the live set and other rows enter it. The owner of a posting is never updated, and neither is its amount. The immutable record keeps a consumed row forever.

A balance is therefore not a field that a write has to keep in step. It is a sum over the live set, so it cannot drift away from the journal.

Bitcoin names the same shape, where an output stays unspent until one transaction spends it. Kuatia takes the shape and not the chain: no script, no fee and no proof of work.

The one fact the content of an entry cannot carry is whether those postings were still live. The commit transaction settles that: it deletes each consumed id from the live index, and the affected-row count is the single-winner claim. Two concurrent entries that name one posting cannot both get that count, so one of them is refused ([ADR-0012](doc/adr/0012-atomic-storage-commit.md)).

The [glossary](doc/glossary.md#utxo-model) states the four constraints that follow from this shape, and [doc/double-entry.md](doc/double-entry.md) shows why the whole live set is a trial balance.

### How an entry conserves

Per asset, an entry must satisfy `sum(consumed) == sum(created)`. It reaches that in one of two ways, and one entry can use both.

It can create a pair. The entry consumes nothing, and it creates a debit leg beside the credit leg that the debit funds. The two are equal and opposite, so they cancel and both sides of the entry come to nothing. That pair is how value enters the ledger, and how it leaves. The check cancels exactly that pair first, by matching a created debit against a created credit of the same magnitude.

Otherwise what the entry consumes, it creates again in the same asset. A created leg can name another owner, and that is a payment. Selection breaks a balance into postings, so one leg can answer several payees at once and return the rest as change. `compact` folds a set back the other way, into one leg of its net sum. A reversal is the same shape backwards: it consumes what the original created, and it creates again what the original consumed.

| The entry | Consumed | Created | Why it conserves |
|---|---|---|---|
| value enters or leaves | nothing | the credit leg, and a debit leg beside it | the pair is equal and opposite, so it cancels |
| a payment that fits exactly | one leg of 25 | one leg of 25, under the payee | one leg replaces one leg |
| a payment out of a larger leg | one leg of 100 | 25 to the payee, and 75 back as change | the two created legs sum to the consumed one |
| one leg answering two payees | one leg of 100 | 25 to Bob, 30 to Carol, and 45 back as change | the three created legs sum to the consumed one |
| an unbounded payer that holds too little | every credit leg it holds | the payee's leg, and a minted debit for the shortfall | the created credit less the minted debit equals what was consumed |
| a compaction | every live leg of one account | one leg of their net sum | the created leg is the sum of the consumed ones |

Append-only is why it looks like this. A posting is never edited, so nothing changes owner and nothing changes amount, and a value move is therefore a consumption and a creation. The consumed row stays in the immutable record as `Spent`, and the new rows carry the value forward.

The check compares the two sums and not the rows, so a created leg needs no counterpart of its own. An unbounded payer that holds 100 and owes 300 consumes its leg of 100 and mints a debit of 200. No pair cancels there, because 300 and 200 are not equal, and the created credit of 300 less that debit of 200 comes to the consumed credit of 100. At the other end, a compaction of legs that net to nothing creates no posting at all.

### Two states, and nothing between them

A posting that exists is `Live` or `Spent`. The state is no column. It is membership of the live index, so nothing can disagree with it. (`PostingState::Missing` is the answer for an id that names no posting, and not a third state of one.) Nothing sits between the two: no reserved state, no held state and no pending state. So the set an account holds and the set it can spend are one set. A pending or an inflight state is value parked in an account instead, which [doc/pending-states.md](doc/pending-states.md) covers, and [doc/architecture.md](doc/architecture.md#posting-lifecycle) draws the two states.

A spent posting is value that left this account for another one. The row itself is never reassigned and never edited. The owner stays, the amount stays, and the row leaves the live index.

A created pair is not kept in step after the entry that made it. Spending Alice's credit leg creates a credit leg on Bob, and the debit leg created beside Alice's leg stays live, on the account that issued it. So a consumption is one-sided. Nothing walks back to that account, because the two sides of one entry are not the two sides of the book. `compact` is the clean case of the same thing: it consumes the live legs of one account and creates one posting of their net sum, and no second account takes part at all.

A bound falls out of that. Because nothing reaches back, the legs an entry may create on an account decide what that account's live set is made of, and nothing else does. An account that forbids overdraft can never have a debit leg created on it. So every live posting it owns is a credit leg, each magnitude is never negative, and their sum cannot fall below zero. The account pays by consuming those legs and taking back the change. An account that forbids a surplus is the exact mirror: it owns debit legs only, its balance cannot rise above zero, and it absorbs a credit by consuming a debit leg it issued.

So each bound holds from the content of one entry. Validation reads no balance, the commit transaction reads no balance, and nothing locks an account to hold a figure still ([the balance constraint](doc/accounts.md#balance-constraint), [ADR-0034](doc/adr/0034-a-bound-is-a-rule-about-a-leg.md)).

## How a posting is created

`commit` runs three steps: resolve, then validate in the pure core, then one storage transaction. Resolve is the step that decides which postings exist afterwards. It reads the live set and writes nothing. It turns the movements a caller states into an `Envelope`, which is a list of posting ids to consume beside a list of postings to create.

Resolve makes two passes:

1. Draft one credit leg on the account that each movement credits, then net both sides per (account, asset) pair.
2. Cover each net from the legs the account already holds.

The netting of pass 1 is what makes several movements share one selection. A transfer that debits Alice twice, for 50 and for 30, selects her legs one time for 80.

A bound names the leg an account may not create, and selection is how the account settles a net it cannot create that leg for ([ADR-0034](doc/adr/0034-a-bound-is-a-rule-about-a-leg.md)).

| The account | Covers a net debit by | Covers a net credit by |
|---|---|---|
| forbids overdraft | consuming its credit legs largest-first, or failing | taking a credit leg |
| forbids a surplus | taking a debit leg | consuming its debit legs largest-first, or failing |
| neither | consuming its credit legs, then minting the rest | taking a credit leg |

Selection takes the live legs of the side the account may consume, largest first, and it stops once their sum meets the net. The store answers that covering prefix and not the whole live set ([ADR-0037](doc/adr/0037-a-selection-read-answers-a-covering-prefix.md)). The posting id breaks a tie between two legs of one magnitude, so the same intent resolves to the same envelope, and therefore to the same transfer id.

So each created posting comes from one of three places:

| The leg | What makes it | Its payer |
|---|---|---|
| the destination leg | pass 1 drafts it for the account the movement credits | the debited account |
| change | the selected legs exceed the net, so the remainder goes back on the same side | its own owner |
| the minted leg | the legs fall short and the account has no bound, so it mints the opposite side for the shortfall | none |

Change names its own owner as its payer, which is what tells it from a leg the account issued. The turnover read depends on that distinction, because change counts on neither side of a turnover.

An account that holds too little and carries a bound creates no leg at all. It fails with `InsufficientFunds`. An account that is absent from the loaded set counts as one that forbids overdraft, so an under-fetch refuses the transfer and never mints value.

### A deposit and a payment, posting by posting

`external` carries no bound, and Alice and Bob forbid overdraft.

The deposit `external → alice` of 100 consumes nothing. Alice takes the credit leg that pass 1 drafted. `external` owes a net debit of 100 and holds no credit leg to consume, so it mints one:

| Consumed | Created |
|---|---|
| nothing | Alice, credit 100, payer `external` |
| | `external`, debit 100 |

That is the created pair of the first table row, so both sides of the entry come to nothing.

The payment `alice → bob` of 25 then spends the leg the deposit created:

| Consumed | Created |
|---|---|
| Alice, credit 100 (now `Spent`) | Bob, credit 25, payer Alice |
| | Alice, credit 75, payer Alice (change) |

```mermaid
graph LR
    L["Alice · credit 100<br/>(live)"] -->|consumed| E["entry<br/>alice → bob 25"]
    E -->|created| B["Bob · credit 25"]
    E -->|created| C["Alice · credit 75<br/>(change)"]
```

Here the consumed side sums to a credit of 100, and so does the created side. The [balance bounds example](doc/examples/overdraft.md) runs every path in the table above and prints the postings it produced.

## Crates

An application depends on **kuatia** alone. It re-exports the whole chain, and
the SQL backend comes as `kuatia::sql` behind the `sqlite` or the `postgres`
feature. So a crate below it is reachable, and no manifest names it. They are
published for custom development: a hand-written `Store`, or an embedding of
the pure core with no async layer at all.

| Crate | Purpose |
|-------|---------|
| **kuatia** | What you depend on. Async resource layer: `Ledger`, the atomic commit engine, intent-layer API. |
| **kuatia-core** | Pure, sans-IO decision logic: validation, hashing, posting selection. |
| **kuatia-types** | Domain types: `AccountId`, `Posting`, `Transfer`, `Asset`, `Amount`. |
| **kuatia-money** | The `Cent` monetary type behind `Amount`. Its integer width is swappable and never appears in a public signature. |
| **kuatia-storage** | `Store` trait (8 sub-traits), `InMemoryStore`, `store_tests!` conformance macro. |
| **kuatia-storage-sql** | SQL-backed `Store`: SQLite and PostgreSQL via sqlx. |

## Quick Example

`kuatia` is the only crate to name in `Cargo.toml`:

```toml
[dependencies]
kuatia = "0.5"
tokio = { version = "1", features = ["full"] }
```

An asset is registered by code on first sight, and the handle it returns is
what every amount is denominated in. `"100.00"` parses at that asset's own
scale. Alice and Bob forbid overdraft, so neither balance can go negative.
`external` is the boundary account where value enters and leaves. It permits
overdraft, so it takes a debit leg for whatever it funds and its balance is the
mirror of what the ledger holds.

```rust
use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());

    let usd = ledger.asset("USD", "$", 2).await?;

    let alice = 1;
    let bob = 2;
    let external = 99;

    ledger
        .create_account(Account::debit_must_not_exceed_credit(alice))
        .await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(bob))
        .await?;
    ledger.create_account(Account::new(external)).await?;

    ledger
        .transfer(external, alice, ("100.00", &usd), "funding-1")
        .await?;
    ledger
        .transfer(alice, bob, ("25.00", &usd), "order-1")
        .await?;

    println!("alice: {}", ledger.balance(alice, &usd).await?);
    println!("bob:   {}", ledger.balance(bob, &usd).await?);

    Ok(())
}
```

That is `crates/kuatia/examples/quickstart.rs` verbatim. Run it with
`cargo run -p kuatia --example quickstart`; a test fails if the two drift.

### Persistence

The SQLite and PostgreSQL backend is a feature of the same crate:

```toml
kuatia = { version = "0.5", features = ["sqlite"] }
```

```rust
let ledger = Ledger::connect("sqlite://ledger.db?mode=rwc").await?;
```

Only that line changes. The URL scheme picks the backend, and `connect`
installs the driver, sizes the pool and applies the schema.

## Documentation

[`doc/`](doc/README.md) holds the full documentation: the model, the accounting
mapping, the crate and SQL schema reference, and the ADR log.

[Beside TigerBeetle and Formance](doc/comparison.md) takes one currency trade
and shows where each debit lands in each of the three.

It is also an mdbook, so the same files render with a table of contents,
search, and the mermaid diagrams drawn rather than printed. That needs `mdbook`
and `mdbook-mermaid`.

```sh
cargo install mdbook mdbook-mermaid
mdbook serve                       # localhost:3000
mdbook build                       # into target/book
```

## License

See [LICENSE](LICENSE) for details.
