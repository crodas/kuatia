//! Fund an account from the boundary, then move value back out of the ledger.
//!
//! Both calls are the same verb. The boundary account permits overdraft, so it
//! mints a debit leg for the funding, and it holds the mirror of whatever value
//! sits inside the ledger. The amounts are in the written form,
//! parsed at the two decimals of the asset itself.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --features sqlite --example withdraw
//! ```

use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::connect("sqlite::memory:").await?;

    let alice = 1;
    let external = 99;

    let usd = ledger.asset("USD", "$", 2).await?;

    ledger
        .create_account(Account::debit_must_not_exceed_credit(alice))
        .await?;
    ledger.create_account(Account::new(external)).await?;

    ledger
        .transfer(external, alice, ("100.00", &usd), "deposit-1")
        .await?;
    println!(
        "after deposit:  alice = {}",
        ledger.balance(alice, &usd).await?
    );

    ledger
        .transfer(alice, external, ("30.00", &usd), "withdrawal-1")
        .await?;
    println!(
        "after withdraw: alice = {}",
        ledger.balance(alice, &usd).await?
    );

    // The boundary account is the mirror of what the ledger holds, so its
    // balance reads negative. That is the arithmetic and not the report: the
    // account is debit normal, which is the default, so a report states the same
    // figure on its own side.
    println!(
        "\nexternal boundary: {}",
        ledger.balance(external, &usd).await?
    );
    println!(
        "  on its normal side: {}",
        ledger.balance_in_normal_side(external, &usd).await?
    );

    // A balance of -70.00 does not say that 130.00 crossed the boundary. Only
    // the turnover does.
    let flow = ledger.turnover(external, &usd).await?;
    println!("  funded out:  {}", flow.debit);
    println!("  taken back:  {}", flow.credit);

    Ok(())
}
