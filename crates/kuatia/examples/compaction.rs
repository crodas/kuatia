//! Compaction: an account that permits overdraft gathers postings nothing
//! consumes, and one entry folds them into their net.
//!
//! Such an account proves nothing when it is debited, so it mints a debit leg
//! rather than spending a credit one. Selection never consumes a debit leg, so
//! its live set only grows, and this is how a caller nets it back down.
//!
//! The fold moves no money, so no balance read changes its answer, and
//! `turnover` records nothing for it either.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --features sqlite --example compaction
//! ```

use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::connect("sqlite::memory:").await?;

    let customer = 1;
    let external = 99;
    let usd = ledger.asset("USD", "$", 2).await?;

    ledger
        .create_account(Account::debit_must_not_exceed_credit(customer))
        .await?;
    ledger.create_account(Account::new(external)).await?;

    for amount in ["100.00", "200.00", "300.00", "400.00"] {
        ledger
            .transfer(
                external,
                customer,
                (amount, &usd),
                format!("deposit {amount}"),
            )
            .await?;
    }
    ledger
        .transfer(customer, external, ("150.00", &usd), "withdrawal")
        .await?;

    println!("The boundary account funded every deposit and took the withdrawal:");
    print_live(&ledger, external, &usd).await?;
    println!("  balance {}", ledger.balance(external, &usd).await?);
    println!("  nothing consumes these, so they only accumulate\n");

    let receipt = ledger
        .compact(external, &usd)
        .await?
        .expect("five live postings fold");

    println!("After compact(external, USD):");
    print_live(&ledger, external, &usd).await?;
    println!("  balance {}", ledger.balance(external, &usd).await?);
    println!("  the same balance, in one posting");
    println!("  entry {}", hex(&receipt.transfer_id));

    // A second call has nothing left to gain.
    match ledger.compact(external, &usd).await? {
        None => println!("  a second call folds nothing"),
        Some(_) => println!("  a second call folded again, which it should not"),
    }

    Ok(())
}

async fn print_live(
    ledger: &Ledger,
    account: impl Into<AccountId>,
    asset: &std::sync::Arc<Asset>,
) -> Result<(), Box<dyn std::error::Error>> {
    for (posting, state) in ledger.postings_with_state(account).await? {
        if posting.amount.asset_id() == asset.id && state == PostingState::Live {
            println!(
                "    {:<6} {:>12}",
                posting.side.to_string(),
                posting.amount.to_string()
            );
        }
    }
    Ok(())
}

fn hex(id: &TransferId) -> String {
    id.0.iter().take(6).map(|b| format!("{b:02x}")).collect()
}
