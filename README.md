# kuatia

> **kuatia** (kuatiʼa): Guaraní for *paper*, *document*, *writing*.
> A fitting name for a small, append-only ledger library.

Auditable, multi-asset UTXO-style ledger in Rust.

## Overview

kuatia models value as **postings**. Each posting is a quantity of one asset on
one side of the book, and exactly one account owns it. A `Direction` on its
amount says whether the
entry is a debit or a credit, and the amount is a magnitude. Every transfer
enforces per-asset conservation. This gives the same safety guarantee as
double-entry bookkeeping (`Σ debits = Σ credits`), expressed as
`sum(consumed) == sum(created)` per asset, where a sum of amounts subtracts a debit from a credit.
There are no mutable balance fields, and an account's balance is always the sum
of its live postings.

It supports **journaling**. A committed transfer is a journal entry. A transfer
with several movements is a compound journal entry: one balanced event that
touches many accounts. It touches many assets too, because each asset balances
on its own. The append-only transfer log is the accounting journal. A replay of
that log rebuilds every balance, so the ledger is auditable by construction. See
[doc/journaling.md](doc/journaling.md).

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

## Two ways value moves

A bound names the leg an account may not create, and selection is how the
account settles a net it cannot create that leg for.

| The account | Covers a net debit by | Covers a net credit by |
|---|---|---|
| forbids overdraft | consuming its credit legs largest-first, or failing | taking a credit leg |
| forbids a surplus | taking a debit leg | consuming its debit legs largest-first, or failing |
| neither | consuming its credit legs, then minting the rest | taking a credit leg |

Per-asset conservation holds every way. A minted pair satisfies it as zero
against zero, because it consumes nothing and the two new legs cancel. The code
and the records call that a mint, or the offset
([ADR-0034](doc/adr/0034-a-bound-is-a-rule-about-a-leg.md)). The
[balance bounds example](doc/examples/overdraft.md) runs both paths and prints
the postings.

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
