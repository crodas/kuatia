//! Register an asset, open two accounts, fund one from the boundary and pay the
//! other. Needs no database and no feature, so it is the shortest whole program
//! the ledger has.
//!
//! Alice and Bob must never go negative, and the boundary account must, because
//! it holds the mirror of every unit of value inside the ledger.
//!
//! A caller writes amounts and never a side. The ledger derives one per leg:
//! the account a movement comes from is debited and the one it goes to is
//! credited. The `overdraft` example prints the legs themselves.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example quickstart
//! ```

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
