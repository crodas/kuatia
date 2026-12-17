//! A Bitcoin exchange desk, in two trees.
//!
//! An exchange has to answer two questions about the same coin, and they are not
//! the same question:
//!
//! - **Where does the value sit?** In the bank, posted to a liquidity provider,
//!   in the hot wallet, in cold storage.
//! - **Who is owed it?** A client balance is a claim on the exchange, and it
//!   moves when clients trade even though no coin does.
//!
//! So the accounts form two trees. The **custody** tree tracks where value is:
//! `fiat_vault`, `lp_fiat`, `hot_wallet`, `cold_wallet`, `pending_deposits`. The
//! **claims** tree
//! tracks what the exchange owes: `alice`, `bob`. Every one of them is funded
//! from a boundary account, which is an account that is allowed to go negative
//! and therefore carries the mirror of what the ledger holds.
//!
//! That is why a client deposit is one entry with two movements. The coin
//! arrives in custody *and* the exchange takes on an obligation. Both of those
//! are credits, so both need a debit facing them, and each comes from its own
//! boundary. A single transfer cannot express it, and a compound one can.
//!
//! The payoff is the last report. Summing the custody tree against the claims
//! tree is a solvency check: every coin a client is owed is a coin the exchange
//! actually holds.
//!
//! BTC is priced at $60,000 throughout, so every figure is checkable by eye.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example exchange
//! ```

use kuatia::error::LedgerError;
use kuatia::prelude::*;

// The boundaries. Value enters and leaves the ledger through these, so each one
// carries the mirror of what the ledger holds. None of them takes a flag,
// because all three have to go negative to do their job.
const BANK: i64 = 1000;
const CHAIN: i64 = 1001;
const CLAIMS: i64 = 1002;

// The custody tree: where the exchange's value actually sits. All floored, so
// none of them can move out more than it holds.
const FIAT_VAULT: i64 = 2000;
const LP_FIAT: i64 = 2001;
const HOT_WALLET: i64 = 2002;
const COLD_WALLET: i64 = 2003;
const PENDING_DEPOSITS: i64 = 2004;

// The claims tree: what the exchange owes. Floored and credit normal.
const ALICE: i64 = 10;
const BOB: i64 = 11;

// Fee income.
const FEES: i64 = 4000;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());

    // Each asset is registered by code on first sight. The precision lives on
    // the asset, so "0.08" parses as eight million satoshi and "5000.00" as
    // 500,000 cents, and neither string carries a decimal count beside it.
    let usd = ledger.asset("USD", "$", 2).await?;
    let btc = ledger.asset("BTC", "\u{20bf}", 8).await?;

    for id in [BANK, CHAIN, CLAIMS] {
        ledger.create_account(Account::new(id)).await?;
    }
    for id in [
        FIAT_VAULT,
        LP_FIAT,
        HOT_WALLET,
        COLD_WALLET,
        PENDING_DEPOSITS,
    ] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await?;
    }
    ledger.create_account(Account::new(FEES)).await?;

    // A client wallet is what the exchange owes that client, so it is credit
    // normal: a report states its balance as a positive figure with no flip. It
    // is floored too, so a client cannot spend what they have not deposited.
    for id in [ALICE, BOB] {
        let mut wallet = Account::credit_normal(id);
        wallet.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
        ledger.create_account(wallet).await?;
    }

    // -- The exchange's own working capital ----------------------------------

    // One movement, because this money is the exchange's own. Nobody is owed it,
    // so the claims tree stays out of it.
    ledger
        .transfer(BANK, FIAT_VAULT, ("100000.00", &usd), "working-capital")
        .await?;

    // -- Inbound USD from a client -------------------------------------------

    // Alice wires $5,000. Two things become true at once: the cash is in our
    // bank account, and we owe Alice $5,000. Each is a credit, so each needs its
    // own boundary debit, and one compound entry records both. Half of this
    // entry would be a lie in either direction.
    let alice_in = TransferBuilder::new()
        .transfer(BANK, FIAT_VAULT, ("5000.00", &usd))
        .transfer(CLAIMS, ALICE, ("5000.00", &usd))
        .reference("alice-deposit")
        .build()?;
    ledger.commit(alice_in).await?;

    // -- Moving client funds to the liquidity provider -----------------------

    // Fiat goes to the LP so the desk can quote against it. This is a custody
    // move: it changes where the money sits and not how much there is, and it
    // touches no claim, because nobody's balance changed.
    ledger
        .transfer(FIAT_VAULT, LP_FIAT, ("40000.00", &usd), "post-to-lp")
        .await?;

    println!("After the USD inbound and the move to the liquidity provider:");
    println!(
        "  in our bank    {}",
        ledger.balance(FIAT_VAULT, &usd).await?
    );
    println!("  with the LP    {}", ledger.balance(LP_FIAT, &usd).await?);
    println!("  owed to alice  {}", ledger.balance(ALICE, &usd).await?);

    // -- Inbound BTC from a client -------------------------------------------

    // Bob sends 0.1 BTC. It is seen on-chain and not yet confirmed, so it lands
    // in a pending account and no claim is issued. The ledger has one state,
    // which is committed, so a workflow state is value parked in an account you
    // control: the status of this deposit is the balance of that account, and a
    // status that is the money cannot drift from it.
    //
    // A reorg would send it straight back out with `pending -> chain`, and no
    // client balance was ever touched.
    ledger
        .transfer(CHAIN, PENDING_DEPOSITS, ("0.1", &btc), "bob-deposit-seen")
        .await?;

    // Confirmed. Now it joins the float and the obligation is taken on, in the
    // same shape as the wire: coin into custody, and a claim against it.
    let bob_in = TransferBuilder::new()
        .transfer(PENDING_DEPOSITS, HOT_WALLET, ("0.1", &btc))
        .transfer(CLAIMS, BOB, ("0.1", &btc))
        .reference("bob-deposit-confirmed")
        .build()?;
    ledger.commit(bob_in).await?;

    // Most of it is swept to cold storage, leaving a working float hot. Another
    // custody move: Bob is still owed his whole 0.1, wherever it is kept.
    ledger
        .transfer(HOT_WALLET, COLD_WALLET, ("0.08", &btc), "sweep-to-cold")
        .await?;

    println!("\nAfter the BTC inbound and the sweep to cold storage:");
    println!(
        "  still pending  {}",
        ledger.balance(PENDING_DEPOSITS, &btc).await?
    );
    println!(
        "  hot wallet     {}",
        ledger.balance(HOT_WALLET, &btc).await?
    );
    println!(
        "  cold wallet    {}",
        ledger.balance(COLD_WALLET, &btc).await?
    );
    println!("  owed to bob    {}", ledger.balance(BOB, &btc).await?);

    // -- A trade, which moves no coin ----------------------------------------

    // Alice buys 0.04 BTC from Bob at $60,000, and pays a 0.5% fee. Every
    // movement here is in the claims tree. Not one satoshi leaves the hot
    // wallet, because the exchange holds the coin either way and only the name
    // against it changed. That is what an on-book trade is.
    //
    // Alice is debited twice in USD, and resolve aggregates that into one net
    // debit of 2,412.00 before it selects a posting, so the fee costs one
    // selection pass and not two.
    let trade = TransferBuilder::new()
        .transfer(ALICE, BOB, ("2400.00", &usd))
        .transfer(ALICE, FEES, ("12.00", &usd))
        .transfer(BOB, ALICE, ("0.04", &btc))
        .reference("alice-buys-btc")
        .build()?;
    ledger.commit(trade).await?;

    // -- Outbound USD -------------------------------------------------------

    // Alice withdraws $500. The mirror of the deposit: the claim is extinguished
    // and the cash leaves the bank, in one entry.
    let alice_out = TransferBuilder::new()
        .transfer(ALICE, CLAIMS, ("500.00", &usd))
        .transfer(FIAT_VAULT, BANK, ("500.00", &usd))
        .reference("alice-withdrawal")
        .build()?;
    ledger.commit(alice_out).await?;

    // -- Outbound BTC -------------------------------------------------------

    // Bob withdraws 0.05 BTC, and the hot wallet holds 0.02. The hot wallet is
    // floored, so the entry is refused rather than sending coin that is not
    // there. This is the operational failure a desk actually has, and the ledger
    // catches it before anything is broadcast.
    let early = TransferBuilder::new()
        .transfer(BOB, CLAIMS, ("0.05", &btc))
        .transfer(HOT_WALLET, CHAIN, ("0.05", &btc))
        .reference("bob-withdrawal")
        .build()?;
    match ledger.commit(early).await {
        Err(LedgerError::Selection(e)) => {
            println!("\nBob's withdrawal, before the hot wallet is topped up:");
            println!("  refused: {e}");
        }
        Err(other) => println!("\n  refused for another reason: {other}"),
        Ok(_) => println!("\n  committed, which it should not have"),
    }

    // Top the hot wallet up out of cold storage, then the same entry lands.
    ledger
        .transfer(COLD_WALLET, HOT_WALLET, ("0.05", &btc), "top-up-hot")
        .await?;
    let bob_out = TransferBuilder::new()
        .transfer(BOB, CLAIMS, ("0.05", &btc))
        .transfer(HOT_WALLET, CHAIN, ("0.05", &btc))
        .reference("bob-withdrawal")
        .build()?;
    ledger.commit(bob_out).await?;
    println!("  after the top-up it commits, and the coin leaves the hot wallet");

    // -- What the books say now ----------------------------------------------

    println!("\nCustody, which is where the value sits:");
    for (label, id, asset) in [
        ("in our bank ", FIAT_VAULT, &usd),
        ("with the LP ", LP_FIAT, &usd),
        ("hot wallet  ", HOT_WALLET, &btc),
        ("cold wallet ", COLD_WALLET, &btc),
    ] {
        println!(
            "  {label} {:>15}",
            ledger.balance(id, asset.id).await?.to_string()
        );
    }

    println!("\nClaims, which is what we owe:");
    for (label, id) in [("alice", ALICE), ("bob  ", BOB)] {
        println!(
            "  {label} {:>15} {:>15}",
            ledger.balance(id, &usd).await?.to_string(),
            ledger.balance(id, &btc).await?.to_string(),
        );
    }
    println!(
        "  fees  {:>15}",
        ledger.balance(FEES, &usd).await?.to_string()
    );

    // A boundary account is debit normal, which is the default, so its balance
    // reads negative and a report states the same figure on its own side. A
    // client wallet is credit normal, so the two reads agree there, and that
    // agreement is the whole reason to set the flag.
    println!("\nThe boundaries, stated on the side each one is normally on:");
    for (label, id, asset) in [
        ("bank  ", BANK, &usd),
        ("chain ", CHAIN, &btc),
        ("claims", CLAIMS, &usd),
    ] {
        println!(
            "  {label}  balance {:>14}   on its own side {:>14}",
            ledger.balance(id, asset.id).await?.to_string(),
            ledger
                .balance_in_normal_side(id, asset.id)
                .await?
                .to_string(),
        );
    }

    // The hot wallet rests at a float and is the busiest account on the desk.
    // Only the turnover shows that: a deposit in, a sweep out, a top-up in and a
    // withdrawal out, for a balance that barely moved.
    let flow = ledger.turnover(HOT_WALLET, &btc).await?;
    println!("\nThe hot wallet:");
    println!("  rests at  {}", ledger.balance(HOT_WALLET, &btc).await?);
    println!("  took in   {}", flow.credit);
    println!("  paid out  {}", flow.debit);

    // -- Solvency ------------------------------------------------------------

    // The two trees, compared. Every coin a client is owed is a coin the
    // exchange holds, and the surplus on the fiat side is the working capital it
    // put in itself. A desk that is short shows up here as custody below claims.
    println!("\nSolvency, custody against claims:");
    let btc_custody = sum(&ledger, &btc, &[HOT_WALLET, COLD_WALLET, PENDING_DEPOSITS]).await?;
    let btc_owed = sum(&ledger, &btc, &[ALICE, BOB]).await?;
    println!("  BTC held {btc_custody}, owed {btc_owed}");
    assert_eq!(btc_custody, btc_owed, "every coin owed must be a coin held");

    let usd_custody = sum(&ledger, &usd, &[FIAT_VAULT, LP_FIAT]).await?;
    let usd_owed = sum(&ledger, &usd, &[ALICE, BOB, FEES]).await?;
    println!("  USD held {usd_custody}, owed {usd_owed}");
    println!(
        "    the difference is our own capital: {}",
        usd_custody.checked_sub(&usd_owed)?
    );

    // And the trial balance. Every asset sums to zero across every account,
    // because each transfer conserved it.
    //
    // The ledger will not answer this: a sum across accounts has no shard key
    // and its cost grows with the ledger, so every read it offers is bounded by
    // one account (ADR-0023). A figure like this belongs in the application, or
    // in a read model built off the event stream.
    println!("\nTrial balance:");
    let every = [
        BANK,
        CHAIN,
        CLAIMS,
        FIAT_VAULT,
        LP_FIAT,
        HOT_WALLET,
        COLD_WALLET,
        PENDING_DEPOSITS,
        FEES,
        ALICE,
        BOB,
    ];
    for asset in [&usd, &btc] {
        let total = sum(&ledger, asset, &every).await?;
        println!("  {} sums to {}", asset.code, total);
        assert!(total.is_zero(), "{} did not conserve", asset.code);
    }

    Ok(())
}

/// Add one asset's balance across several accounts.
///
/// The ledger offers no read that folds value across accounts, so an
/// application that wants a figure like this adds the per-account reads itself.
async fn sum(
    ledger: &Ledger,
    asset: &std::sync::Arc<Asset>,
    accounts: &[i64],
) -> Result<Amount, LedgerError> {
    let mut total = Amount::zero(std::sync::Arc::clone(asset));
    for id in accounts {
        total = total.checked_add(&ledger.balance(*id, asset.id).await?)?;
    }
    Ok(total)
}
