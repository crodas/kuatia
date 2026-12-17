//! What a balance cannot say, and the side a report states a figure on.
//!
//! A balance says where an account stands. It cannot say how much passed
//! through it: an account that took in 1000 and paid out 1000 stands at zero
//! and is not idle. `turnover` answers that, and both of its totals are
//! magnitudes that never fall.
//!
//! A signed balance is a net credit position, which is the arithmetic the
//! ledger needs and not how a report reads. `balance_in_normal_side` states the
//! figure on the side the account is normally on, so a boundary account reads
//! positive where `balance` reads negative.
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

    // The wallet is credit normal: it holds value, so it is normally net
    // credited and its balance already reads positive. The boundary account
    // takes the default, debit normal, because it funds the ledger.
    // A flag is a bit, so two of them combine on the record the constructor
    // returns. The normal side bounds nothing, so it sits beside the floor.
    let mut wallet_account = Account::credit_normal(wallet);
    wallet_account.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
    ledger.create_account(wallet_account).await?;
    ledger
        .create_account(Account::credit_normal(merchant))
        .await?;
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
    // mirror of what the ledger holds. A report states that on its own side.
    println!("\nexternal (debit normal, which is the default)");
    println!(
        "  balance            {}",
        ledger.balance(external, &usd).await?
    );
    println!(
        "  on its normal side {}",
        ledger.balance_in_normal_side(external, &usd).await?
    );

    // A credit-normal account is already net credited, so the two agree.
    println!("\nmerchant (credit normal)");
    println!(
        "  balance            {}",
        ledger.balance(merchant, &usd).await?
    );
    println!(
        "  on its normal side {}",
        ledger.balance_in_normal_side(merchant, &usd).await?
    );

    Ok(())
}
