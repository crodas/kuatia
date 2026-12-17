//! Split one fee between three parties, exactly.
//!
//! The remainder is the whole problem. One hundred minor units into three equal
//! shares is thirty-three each and one left over, and the conservation check
//! refuses an entry that drops it or duplicates it. `allocate` owns that rule
//! so a caller never writes it (ADR-0043).
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example split
//! ```

use kuatia::prelude::*;
use kuatia_core::allocate;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let usd = ledger.asset("USD", "$", 2).await?;

    let payer = 1;
    let parties = [10, 11, 12];
    let external = 99;

    ledger
        .create_account(Account::debit_must_not_exceed_credit(payer))
        .await?;
    for id in parties {
        ledger
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await?;
    }
    ledger.create_account(Account::new(external)).await?;
    ledger
        .transfer(external, payer, ("1.00", &usd), "funding")
        .await?;

    let fee = usd.amount("1.00")?;
    let shares = allocate(&fee, &[1, 1, 1])?;

    let mut builder = TransferBuilder::new();
    for (account, share) in parties.into_iter().zip(shares) {
        builder = builder.transfer(payer, account, share);
    }
    ledger
        .commit(builder.reference("fee-split").build()?)
        .await?;

    for id in parties {
        println!("{id}: {}", ledger.balance(id, &usd.id).await?);
    }
    println!("payer: {}", ledger.balance(payer, &usd.id).await?);

    Ok(())
}
