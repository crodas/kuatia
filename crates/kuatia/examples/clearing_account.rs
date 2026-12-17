//! An account that value passes through and settles in none of.
//!
//! `AccountFlags::BALANCE_MUST_NET_TO_ZERO` bounds a balance at exactly zero.
//! A clearing or suspense account must hold nothing at rest, which neither the
//! floor nor the ceiling can say: each of those permits a range on one side.
//!
//! The rule bounds the balance and never a posting, which is what lets one
//! transfer credit the account and debit it at once. An entry that would leave
//! value behind is refused instead.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example clearing_account
//! ```

use kuatia::error::LedgerError;
use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let usd = ledger.asset("USD", "$", 2).await?;

    let external = 99;
    let clearing = 5;
    let merchant = 2;

    ledger.create_account(Account::new(external)).await?;
    ledger
        .create_account(Account::balance_must_net_to_zero(clearing))
        .await?;
    ledger.create_account(Account::new(merchant)).await?;

    // One movement in and nothing out: the clearing account would be left
    // holding 100, so the entry is refused.
    println!("A transfer that parks value in the clearing account:");
    match ledger
        .transfer(external, clearing, usd.amount("100.00")?, "park")
        .await
    {
        Err(LedgerError::Validation(ValidationError::NotCleared { projected, .. })) => {
            println!("  refused, because it would leave {projected} minor units behind");
        }
        Err(other) => println!("  refused for another reason: {other}"),
        Ok(_) => println!("  committed, which it should not have"),
    }
    println!("  balance still {}", ledger.balance(clearing, &usd).await?);

    // Two movements in one transfer: a credit in and a debit out, which net to
    // zero. The movements of one transfer are simultaneous, so both legs are
    // written together and the bound is satisfied when it is checked.
    println!("\nThe same value routed through, in one transfer:");
    let routed = TransferBuilder::new()
        .transfer(external, clearing, usd.amount("100.00")?)
        .transfer(clearing, merchant, usd.amount("100.00")?)
        .reference("route")
        .build()?;
    ledger.commit(routed).await?;

    println!(
        "  clearing balance {}",
        ledger.balance(clearing, &usd).await?
    );
    println!(
        "  merchant balance {}",
        ledger.balance(merchant, &usd).await?
    );

    // The balance is zero and the account was not idle. That is the pair the
    // turnover exists to report.
    let flow = ledger.turnover(clearing, &usd).await?;
    println!("  clearing credited {}", flow.credit);
    println!("  clearing debited  {}", flow.debit);

    Ok(())
}
