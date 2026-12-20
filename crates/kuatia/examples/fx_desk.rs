//! A dealer desk that quotes a rate and takes the other side of it.
//!
//! The `exchange` example runs a matched trade: Alice buys from Bob, and the
//! desk is not a party to it. This is the other design. The desk quotes, the
//! client takes the quote, and the desk is the counterparty on both legs. So
//! the entry needs an account that stands for the desk's own book, and
//! `market` is it. It carries no flag, because a quote takes either side.
//!
//! The trade is one transfer of four movements, and it balances twice. Each
//! asset is its own conservation boundary, so the dollars sum to nothing and
//! the coin sums to nothing, independently. Nothing checks the 2,400.00
//! against the 0.04: the rate is the caller's arithmetic, and a transposed one
//! commits cleanly.
//!
//! No coin moves. The desk holds it before and after, so the hot wallet and
//! the rest of the custody tree stay out of the entry. What the trade changes
//! is who carries the risk, and the `market` balance per asset is that
//! position.
//!
//! BTC is priced at $60,000 and the fee is 0.5 percent of each leg, so every
//! figure is checkable by eye.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example fx_desk
//! ```

use kuatia::prelude::*;

const CLAIMS: i64 = 1002;
const MARKET: i64 = 3000;
const FEES: i64 = 4000;
const ALICE: i64 = 10;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());

    let usd = ledger.asset("USD", "$", 2).await?;
    let btc = ledger.asset("BTC", "\u{20bf}", 8).await?;

    for id in [CLAIMS, MARKET, FEES] {
        ledger.create_account(Account::new(id)).await?;
    }
    ledger
        .create_account(Account::debit_must_not_exceed_credit(ALICE))
        .await?;

    ledger
        .transfer(CLAIMS, ALICE, ("2412.00", &usd), "alice-deposit")
        .await?;

    let quote = TransferBuilder::new()
        .transfer(ALICE, MARKET, ("2400.00", &usd))
        .transfer(MARKET, ALICE, ("0.04", &btc))
        .transfer(ALICE, FEES, ("12.00", &usd))
        .transfer(MARKET, FEES, ("0.0002", &btc))
        .reference("alice-takes-the-quote")
        .build()?;
    ledger.commit(quote).await?;

    println!("After the quote:");
    for (label, id) in [("alice ", ALICE), ("market", MARKET), ("fees  ", FEES)] {
        println!(
            "  {label}  {}  {}",
            ledger.balance(id, &usd).await?,
            ledger.balance(id, &btc).await?
        );
    }

    let again = TransferBuilder::new()
        .transfer(ALICE, MARKET, ("2400.00", &usd))
        .transfer(MARKET, ALICE, ("0.04", &btc))
        .reference("alice-takes-it-twice")
        .build()?;
    match ledger.commit(again).await {
        Err(LedgerError::Selection(e)) => {
            println!("\nAlice takes the same quote with no dollars left:");
            println!("  refused: {e}");
        }
        Err(other) => println!("\n  refused for another reason: {other}"),
        Ok(_) => println!("\n  committed, which it should not have"),
    }

    Ok(())
}
