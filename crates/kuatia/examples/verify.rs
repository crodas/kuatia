//! Proving that the store still holds what the ledger claimed.
//!
//! Every invariant the ledger states is enforced when a row is written. None of
//! them is re-checked afterwards, so a row edited in the database, or a hot
//! index that drifted, had nothing to catch it. `verify` is the walk that
//! catches both.
//!
//! It reads the whole transfer log, the whole live index and every account, so
//! its cost grows with the ledger. It is an administrative operation and not a
//! request-path read.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example verify
//! ```

use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let usd = ledger.asset("USD", "$", 2).await?;

    let customer = 1;
    let merchant = 2;
    let external = 99;

    ledger
        .create_account(Account::debit_must_not_exceed_credit(customer))
        .await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(merchant))
        .await?;
    ledger.create_account(Account::new(external)).await?;

    ledger
        .transfer(external, customer, ("100.00", &usd), "funding")
        .await?;
    ledger
        .transfer(customer, merchant, ("30.00", &usd), "purchase")
        .await?;

    let report = ledger.verify().await?;
    println!("transfers checked:     {}", report.transfers_checked);
    println!("live postings checked: {}", report.live_postings_checked);
    println!("accounts checked:      {}", report.accounts_checked);
    println!("cache points checked:  {}", report.cache_points_checked);

    if report.is_clean() {
        println!("\nclean: every record proves what it claimed");
    } else {
        // A finding is a fact about the store, so print each one and let the
        // operator decide. The walk repairs nothing.
        println!("\n{} findings:", report.findings.len());
        for finding in &report.findings {
            println!("  {finding:?}");
        }
    }

    Ok(())
}
