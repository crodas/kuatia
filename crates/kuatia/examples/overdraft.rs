//! The two balance constraints, and the default that has neither.
//!
//! An account with no flag is unbounded in both directions. It proves nothing,
//! so it mints the negative counterpart of whatever it owes. An account that
//! forbids overdraft must cover its debit from its own postings, and one that
//! forbids a surplus must not end up holding value.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example overdraft
//! ```

use kuatia::error::LedgerError;
use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::connect("sqlite::memory:").await?;

    let treasury = 1;
    let wallet = 2;
    let merchant = 3;
    let external = 99;
    let vault = 4;

    let usd = ledger.asset("USD", "$", 2).await?;

    ledger.create_account(Account::new(treasury)).await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(wallet))
        .await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(merchant))
        .await?;
    ledger.create_account(Account::new(external)).await?;
    ledger
        .create_account(Account::credit_must_not_exceed_debit(vault))
        .await?;

    for (account, reference) in [(treasury, "fund-treasury"), (wallet, "fund-wallet")] {
        ledger
            .transfer(external, account, ("30.00", &usd), reference)
            .await?;
    }

    println!("Both accounts hold 30.00 USD. Both now try to pay 70.00 USD.\n");

    println!("treasury permits overdraft (Account::new):");
    print_postings(&ledger, treasury, &usd).await?;

    ledger
        .transfer(treasury, merchant, ("70.00", &usd), "treasury-pays")
        .await?;

    println!(
        "  commit succeeded, balance {}",
        ledger.balance(treasury, &usd).await?
    );
    println!("  it proved nothing, so the 30.00 posting stands and 70.00 was minted:");
    print_postings(&ledger, treasury, &usd).await?;

    println!("\nwallet forbids overdraft (Account::debit_must_not_exceed_credit):");
    print_postings(&ledger, wallet, &usd).await?;

    let refused = ledger
        .transfer(wallet, merchant, ("70.00", &usd), "wallet-pays")
        .await;

    match refused {
        // The shortfall names its own asset, so this reports a quantity without
        // the example having to remember which asset it asked about.
        Err(LedgerError::Selection(shortfall)) => println!(
            "  commit refused: available {}, requested {}",
            shortfall.available, shortfall.requested,
        ),
        Err(other) => println!("  commit refused for another reason: {other}"),
        Ok(_) => println!("  commit succeeded, which it should not have"),
    }

    println!(
        "  balance unchanged at {}",
        ledger.balance(wallet, &usd).await?
    );

    println!("\nvault forbids a surplus (Account::credit_must_not_exceed_debit):");
    let refused = ledger
        .transfer(external, vault, ("10.00", &usd), "fund-vault")
        .await;

    match refused {
        Err(LedgerError::Validation(ValidationError::SurplusExceeded { projected, .. })) => {
            println!("  commit refused: that is a surplus of {projected} minor units")
        }
        Err(other) => println!("  commit refused for another reason: {other}"),
        Ok(_) => println!("  commit succeeded, which it should not have"),
    }

    println!(
        "  balance unchanged at {}",
        ledger.balance(vault, &usd).await?
    );

    Ok(())
}

/// Prints each posting with its lifecycle state, so a consumed positive and a
/// created negative are visible side by side rather than inferred from balances.
async fn print_postings(
    ledger: &Ledger,
    account: impl Into<AccountId>,
    asset: &std::sync::Arc<Asset>,
) -> Result<(), Box<dyn std::error::Error>> {
    for (posting, state) in ledger.postings_with_state(account).await? {
        if posting.amount.asset_id() == asset.id {
            println!("    {:>12}  {:?}", posting.amount.to_string(), state);
        }
    }
    Ok(())
}
