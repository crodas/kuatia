//! Fund two accounts with different assets, then trade between them atomically.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example fund_and_trade
//! ```

use kuatia::ledger::Ledger;
use kuatia_core::*;
use kuatia_storage_sql::SqlStore;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = connect().await?;

    let alice = AccountId::new(1);
    let bob = AccountId::new(2);
    let external = AccountId::new(99);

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
                .deposit(alice, ("100.00", &usd), external)
                .build()?,
        )
        .await?;
    ledger
        .commit(
            TransferBuilder::new()
                .deposit(bob, ("90.00", &eur), external)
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
        .movement(alice, bob, usd.amount("100.00")?)
        .movement(bob, alice, ("90.00", &eur))
        .build()?;
    ledger.commit(trade).await?;

    println!("after trade:");
    print_balances(&ledger, alice, bob, &usd, &eur).await?;

    Ok(())
}

async fn print_balances(
    ledger: &Ledger,
    alice: AccountId,
    bob: AccountId,
    usd: &Asset,
    eur: &Asset,
) -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "  alice: {}, {}",
        ledger.balance(&alice, usd).await?,
        ledger.balance(&alice, eur).await?,
    );
    println!(
        "  bob:   {}, {}",
        ledger.balance(&bob, usd).await?,
        ledger.balance(&bob, eur).await?,
    );
    Ok(())
}

async fn connect() -> Result<Ledger, Box<dyn std::error::Error>> {
    kuatia_storage_sql::install_drivers()?;
    let pool = sqlx::any::AnyPoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;
    let store = SqlStore::new(pool);
    store.migrate().await?;
    let ledger = Ledger::new(store);
    Ok(ledger)
}
