//! Hold a buyer's money until a deal closes, then release it or refund it.
//!
//! Escrow is a pending state, and this ledger has no pending state: every
//! transfer is final the moment it commits. So the state lives in an account.
//! Value sits in an escrow account per agreement. "In escrow" is not a flag
//! anyone set. It is a non-zero balance on that account.
//!
//! See `doc/pending-states.md`.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --features sqlite --example escrow
//! ```

use kuatia::prelude::*;

/// The top-level account each agreement hangs its escrow off, as a subaccount.
/// So no agreement can spend the money of another, and each one closes on its
/// own.
const ESCROW: i64 = 50;

fn escrow_for(agreement: i64) -> AccountId {
    AccountId::with_sub(ESCROW, agreement)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::connect("sqlite::memory:").await?;

    let buyer = 1;
    let seller = 2;
    let bank = 99;

    let usd = ledger.asset("USD", "$", 2).await?;

    ledger
        .create_account(Account::debit_must_not_exceed_credit(buyer))
        .await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(seller))
        .await?;
    ledger.create_account(Account::new(bank)).await?;

    ledger
        .commit(
            TransferBuilder::new()
                .transfer(bank, buyer, ("500.00", &usd))
                .reference("funding-buyer")
                .build()?,
        )
        .await?;

    // Two agreements, so both endings are visible: one releases, one refunds.
    let sale = 7001;
    let cancelled = 7002;

    for agreement in [sale, cancelled] {
        // An escrow account forbids overdraft. That is what makes releasing
        // more than was deposited impossible rather than merely wrong.
        //
        // Not the clearing rule: that pins a balance at zero, and escrow is
        // value that must rest in the account between the deposit and the
        // release. A clearing account is for value that passes straight
        // through inside one transfer.
        ledger
            .create_account(Account::debit_must_not_exceed_credit(escrow_for(agreement)))
            .await?;
    }

    // Enter escrow. An ordinary payment, final on commit.
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(buyer, escrow_for(sale), ("120.00", &usd))
                .reference("escrow-in-7001")
                .build()?,
        )
        .await?;
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(buyer, escrow_for(cancelled), ("80.00", &usd))
                .reference("escrow-in-7002")
                .build()?,
        )
        .await?;

    let watched = [
        ("buyer", buyer.into()),
        ("seller", seller.into()),
        ("escrow(7001)", escrow_for(sale)),
        ("escrow(7002)", escrow_for(cancelled)),
    ];
    report(&ledger, &usd, &watched).await?;

    // Nothing recorded that these are pending. Reading the escrow balance is
    // what tells you, and it is the same read that tells you how much.
    for agreement in [sale, cancelled] {
        let held = ledger.balance(escrow_for(agreement), &usd.id).await?;
        println!("agreement {agreement}: {held} in escrow");
    }

    // The sale closes: release to the seller.
    let held = ledger.balance(escrow_for(sale), &usd.id).await?;
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(escrow_for(sale), seller, held)
                .reference("escrow-release-7001")
                .build()?,
        )
        .await?;

    // The other falls through: refund the buyer, from the same account, by the
    // same kind of transfer. Only the destination differs.
    let held = ledger.balance(escrow_for(cancelled), &usd.id).await?;
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(escrow_for(cancelled), buyer, held)
                .reference("escrow-refund-7002")
                .build()?,
        )
        .await?;

    report(&ledger, &usd, &watched).await?;

    // A drained escrow account holds no live postings, so it can be closed and
    // the agreement is provably finished rather than marked finished.
    for agreement in [sale, cancelled] {
        ledger.close(escrow_for(agreement)).await?;
        println!(
            "agreement {agreement}: escrow closed = {}",
            ledger.get_account(escrow_for(agreement)).await?.is_closed()
        );
    }

    Ok(())
}

async fn report(
    ledger: &Ledger,
    asset: &Asset,
    accounts: &[(&str, AccountId)],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut line = String::new();
    for (label, account) in accounts {
        let balance = ledger.balance(account, asset.id).await?;
        line.push_str(&format!("{label} {balance}  "));
    }
    println!("{}", line.trim_end());
    Ok(())
}
