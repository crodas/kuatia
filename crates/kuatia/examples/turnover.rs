//! What a balance cannot say, and how a report flips a figure.
//!
//! A balance says where an account stands. It cannot say how much passed
//! through it: an account that took in 1000 and paid out 1000 stands at zero
//! and is not idle. `turnover` answers that, and both of its totals are
//! magnitudes that never fall.
//!
//! A balance names the side it stands on, so a boundary account reads as a
//! debit. The ledger records no normal side, so a report that states that
//! figure the other way flips it with `Amount::reversed`.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example turnover
//! ```

use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let usd = ledger.asset("USD", "$", 2).await?;

    let wallet = 1;
    let merchant = 2;
    let external = 99;

    // The wallet and the merchant hold value, so neither may create a debit
    // leg. The boundary funds the ledger, so it takes no bound at all.
    for id in [wallet, merchant] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await?;
    }
    ledger.create_account(Account::new(external)).await?;

    ledger
        .transfer(external, wallet, usd.amount("10.00")?, "funding")
        .await?;
    ledger
        .transfer(wallet, merchant, usd.amount("10.00")?, "purchase")
        .await?;

    // The wallet took in ten and paid out ten, so it stands at nothing.
    println!("wallet");
    println!("  balance   {}", ledger.balance(wallet, &usd).await?);

    // The turnover is what says it was not idle.
    let flow = ledger.turnover(wallet, &usd).await?;
    println!("  credited  {}", flow.credit);
    println!("  debited   {}", flow.debit);

    // The boundary account funded the whole ledger, so its balance is the
    // mirror of what the ledger holds. `reversed` states it the other way, and
    // which accounts take that flip is the caller's to decide.
    println!("\nexternal");
    println!("  balance   {}", ledger.balance(external, &usd).await?);
    println!(
        "  reversed  {}",
        ledger.balance(external, &usd).await?.reversed()
    );

    // The merchant holds credit legs, so its balance already stands where a
    // report reads it.
    println!("\nmerchant");
    println!("  balance   {}", ledger.balance(merchant, &usd).await?);

    Ok(())
}
