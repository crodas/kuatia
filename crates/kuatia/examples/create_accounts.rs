//! Connect to a SQLite-backed ledger and create one account of every shape.
//!
//! An account carries flags, and they answer two different questions. Three of
//! them bound the balance and the ledger enforces them. One declares the side
//! the account is normally on, and it enforces nothing: a report reads it, no
//! guard does.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --features sqlite --example create_accounts
//! ```

use std::collections::BTreeMap;

use kuatia::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::connect("sqlite::memory:").await?;

    // The common case is one line: a version-1 account whose balance may not go
    // negative. It cannot take a debit leg either, so it must cover every debit
    // from the credit postings it holds.
    ledger
        .create_account(Account::debit_must_not_exceed_credit(1))
        .await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(2))
        .await?;

    // A system account (fees, settlement, a market maker): no bound at all, so
    // it mints a debit leg for whatever it owes and proves nothing.
    ledger.create_account(Account::new(50)).await?;

    // A clearing or suspense account: the balance must be exactly zero, so
    // value passes through and settles in none of it. The bound is on the
    // balance and not on a posting, which is what lets one transfer credit the
    // account and debit it at once.
    ledger
        .create_account(Account::balance_must_net_to_zero(60))
        .await?;

    // A liability: it holds what the ledger owes someone, so it is normally net
    // credited. The flag bounds nothing. It is what makes
    // `balance_in_normal_side` state a positive figure for the account, and a
    // bound goes beside it when the account needs one.
    let mut deposits = Account::credit_normal(70);
    deposits.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
    ledger.create_account(deposits).await?;

    // The same thing spelled out, so you can see every field of an `Account`.
    // This boundary account is where value enters and leaves the ledger. The
    // ceiling says the ledger must never owe value to the outside world: no
    // transfer can take out more than went in.
    let external = Account {
        id: AccountId::new(99),
        version: 1, // accounts always start at version 1
        flags: AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT,
        book: DEFAULT_BOOK,        // the implicit default book
        metadata: BTreeMap::new(), // free-form key/value metadata
    };
    ledger.create_account(external).await?;

    // Two combinations are refused, and each says a different thing. The floor
    // with the ceiling would leave an account unable to hold a posting of
    // either side. The clearing rule beside a bound is redundant rather than
    // contradictory: a bound that permits a range could never reject anything
    // the clearing rule admits.
    for (id, flags, why) in [
        (
            101,
            AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT | AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT,
            "the floor with the ceiling",
        ),
        (
            102,
            AccountFlags::BALANCE_MUST_NET_TO_ZERO | AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT,
            "the clearing rule with the floor",
        ),
    ] {
        let mut account = Account::new(id);
        account.flags = flags;
        match ledger.create_account(account).await {
            Err(e) => println!("{why}: refused, {e}"),
            Ok(()) => println!("{why}: created, which it should not have been"),
        }
    }

    // Read them back (latest version of each).
    println!("\naccounts:");
    let mut accounts = ledger.list_accounts().await?;
    accounts.sort_by_key(|a| (a.id.id, a.id.sub));
    for a in &accounts {
        println!("  {:?}  flags={:?}  v{}", a.id, a.flags, a.version);
    }

    Ok(())
}
