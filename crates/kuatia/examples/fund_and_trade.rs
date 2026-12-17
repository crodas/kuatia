//! Fund two accounts with different assets, then trade between them atomically.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --features sqlite --example fund_and_trade
//! ```

use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::connect("sqlite::memory:").await?;

    let alice = 1;
    let bob = 2;
    let external = 99;

    let usd = ledger.asset("USD", "$", 2).await?;
    let eur = ledger.asset("EUR", "\u{20ac}", 2).await?;

    ledger
        .create_account(Account::debit_must_not_exceed_credit(alice))
        .await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(bob))
        .await?;
    ledger.create_account(Account::new(external)).await?;

    // Fund: $100.00 to Alice, 90.00 EUR to Bob. Each string is parsed at its
    // own asset's scale, so neither needs a decimal count spelled out here.
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(external, alice, ("100.00", &usd))
                .build()?,
        )
        .await?;
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(external, bob, ("90.00", &eur))
                .build()?,
        )
        .await?;

    println!("after funding:");
    print_balances(&ledger, alice, bob, &usd, &eur).await?;

    // Trade: Alice gives 100 USD to Bob, Bob gives 90 EUR to Alice. Both legs
    // settle in one atomic transfer, and each asset is conserved independently.
    //
    // The first leg is written from the asset's side, the second as a tuple.
    // Both reach the same conversion; `amount` needs the `Denominate` trait in
    // scope, which the prelude brings.
    let trade = TransferBuilder::new()
        .transfer(alice, bob, usd.amount("100.00")?)
        .transfer(bob, alice, ("90.00", &eur))
        .build()?;
    ledger.commit(trade).await?;

    println!("after trade:");
    print_balances(&ledger, alice, bob, &usd, &eur).await?;

    Ok(())
}

async fn print_balances(
    ledger: &Ledger,
    alice: impl Into<AccountId>,
    bob: impl Into<AccountId>,
    usd: &Asset,
    eur: &Asset,
) -> Result<(), Box<dyn std::error::Error>> {
    let alice = alice.into();
    let bob = bob.into();
    println!(
        "  alice: {}, {}",
        ledger.balance(alice, usd).await?,
        ledger.balance(alice, eur).await?,
    );
    println!(
        "  bob:   {}, {}",
        ledger.balance(bob, usd).await?,
        ledger.balance(bob, eur).await?,
    );
    Ok(())
}
