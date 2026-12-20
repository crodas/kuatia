//! The floor and the ceiling, and the default that has neither.
//!
//! A bound names the leg an entry may not create on the account, and nothing
//! else. An account with no flag may create either, so it spends the credit
//! legs it holds and mints a debit leg for the rest. An account that forbids
//! overdraft creates no debit leg, so it must cover its whole debit from those
//! credit legs. One that forbids a surplus creates no credit leg, so it absorbs
//! a credit only by consuming a debit leg it issued.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --features sqlite --example overdraft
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
    println!("  it spent the 30.00 it held and minted a 40.00 debit for the rest:");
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
        // A credit to such an account cancels value it issued, so it consumes
        // one of its own debit legs. It holds none, so there is nothing to
        // cancel and the shortfall names what it would have needed.
        Err(LedgerError::Selection(shortfall)) => println!(
            "  commit refused: issued {}, asked to absorb {}",
            shortfall.available, shortfall.requested,
        ),
        Err(other) => println!("  commit refused for another reason: {other}"),
        Ok(_) => println!("  commit succeeded, which it should not have"),
    }

    println!(
        "  balance unchanged at {}",
        ledger.balance(vault, &usd).await?
    );

    Ok(())
}

/// Prints each posting with its side and its lifecycle state. The side is what
/// tells a minted debit leg from the credit posting that funded the account.
/// An amount is a magnitude, so neither one is legible with no side beside it.
async fn print_postings(
    ledger: &Ledger,
    account: impl Into<AccountId>,
    asset: &std::sync::Arc<Asset>,
) -> Result<(), Box<dyn std::error::Error>> {
    for (posting, state) in ledger.postings_with_state(account).await? {
        if posting.amount.asset_id() == asset.id {
            // The amount names its own direction now, so the listing does not
            // repeat it in a column of its own.
            println!("    {:>16}  {:?}", posting.amount.to_string(), state);
        }
    }
    Ok(())
}
