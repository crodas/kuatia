//! An exchange that trades on a credit line it has to settle later.
//!
//! The `exchange` example trades customer money the desk already holds. This
//! desk does not. It submits orders to a liquidity provider against a revolving
//! credit line of 1,000,000 EUR, takes delivery of the coin when the provider
//! sends it, and wires the euros days later. So three things have to be true at
//! once, and none of them is a balance:
//!
//! - the customer has the money, and no second order can spend it;
//! - the credit line has the capacity, and no second order can spend that;
//! - neither is given up until the provider says whether it filled.
//!
//! A ledger with one state cannot hold "reserved", so a reservation is value
//! parked in an account the desk controls. That is what an inflight hold is, and
//! one `authorize` of four movements parks the customer euros and the credit
//! capacity in the same transaction. A fill is a `confirm`, a partial fill is a
//! `confirm` of part of each leg, and a rejection is a `void`.
//!
//! The credit line is the one thing the ledger has no flag for. A bound sits at
//! zero, so a limit of 1,000,000 is 1,000,000 EUR of capacity, credited once
//! from the `FACILITY` boundary into an account that forbids overdraft. The
//! account cannot hand out capacity it does not hold, and that is the whole
//! enforcement: no order reads a balance to decide, and two concurrent orders
//! cannot both take the last slice. The authorized limit is the mirror the
//! boundary carries, so
//!
//! ```text
//! available + repaying + reserved + utilized == authorized
//! ```
//!
//! is per-asset conservation, and `report_credit` asserts it at every step.
//!
//! The price of holding capacity in euros is that capacity is not money: the
//! solvency report below names the accounts it sums, because two of them hold
//! EUR that nobody is owed.
//!
//! BTC is priced at 100,000 EUR throughout, so every figure is checkable by
//! eye.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example credit_line
//! ```

use std::sync::Arc;

use kuatia::prelude::*;

// The boundaries. Value enters and leaves through these, so each carries the
// mirror of what the ledger holds and none of them takes a flag.
const BANK: i64 = 1000;
const CHAIN: i64 = 1001;
const CLAIMS: i64 = 1002;
const LP: i64 = 1003;
const FACILITY: i64 = 1004;

// Custody: where the desk's value actually sits. All floored.
const BANK_P: i64 = 2000;
const LP_BTC_RECEIVABLE: i64 = 2001;
const HOT_WALLET: i64 = 2002;
const COLD_WALLET: i64 = 2003;

// The credit line, in two floored accounts. A hold on either one is the
// reserved or the repaying part.
const CREDIT_AVAILABLE: i64 = 2100;
const CREDIT_UTILIZED: i64 = 2101;

// What the desk owes. Floored and credit normal.
const LP_EUR_PAYABLE: i64 = 3000;
const ALICE: i64 = 10;
const BOB: i64 = 11;

// The clock the program passes in, as unix milliseconds. Nothing in the ledger
// runs a timer, so an expiry is a deadline a caller sweeps against.
const CLOCK: i64 = 1_767_225_600_000;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());

    let eur = ledger.asset("EUR", "\u{20ac}", 2).await?;
    let btc = ledger.asset("BTC", "\u{20bf}", 8).await?;

    for id in [BANK, CHAIN, CLAIMS, LP, FACILITY] {
        ledger.create_account(Account::new(id)).await?;
    }
    for id in [
        BANK_P,
        LP_BTC_RECEIVABLE,
        HOT_WALLET,
        COLD_WALLET,
        CREDIT_AVAILABLE,
        CREDIT_UTILIZED,
    ] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await?;
    }
    for id in [LP_EUR_PAYABLE, ALICE, BOB] {
        let mut owed = Account::credit_normal(id);
        owed.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
        ledger.create_account(owed).await?;
    }

    // -- The facility ---------------------------------------------------------

    // The provider authorizes 1,000,000. One transfer, and the limit now exists
    // as capacity that an order can take and nothing else can mint.
    ledger
        .transfer(
            FACILITY,
            CREDIT_AVAILABLE,
            ("1000000.00", &eur),
            "facility-open",
        )
        .await?;
    report_credit(&ledger, &eur, "The facility, opened").await?;

    // -- Customer deposits ----------------------------------------------------

    // Bank P confirms the wire. Two things become true at once: the cash is at
    // the bank, and the desk owes the customer. Each is a credit, so each needs
    // its own boundary debit, and one compound entry records both.
    for (customer, amount, reference) in [
        (ALICE, "10000.00", "deposit-alice-w1"),
        (BOB, "3000.00", "deposit-bob-w1"),
    ] {
        ledger
            .commit(
                TransferBuilder::new()
                    .transfer(BANK, BANK_P, (amount, &eur))
                    .transfer(CLAIMS, customer, (amount, &eur))
                    .reference(reference)
                    .build()?,
            )
            .await?;
    }
    println!("\nAfter the deposits:");
    println!("  at bank p      {}", ledger.balance(BANK_P, &eur).await?);
    println!("  owed to alice  {}", ledger.balance(ALICE, &eur).await?);
    println!("  owed to bob    {}", ledger.balance(BOB, &eur).await?);

    // -- An order, reserved and filled ----------------------------------------

    // Alice buys 0.05 BTC for 5,000 EUR. The authorize parks her euros and the
    // capacity, and drafts the coin she will own, in one transaction. A short
    // balance on either side refuses the whole order, and no order reads a
    // balance to find that out.
    let placed = ledger
        .authorize(order(
            ALICE,
            ("5000.00", &eur),
            ("0.05", &btc),
            "order-1001",
        )?)
        .await?;
    report_credit(&ledger, &eur, "order-1001, reserved").await?;
    println!("  alice, available {}", ledger.balance(ALICE, &eur).await?);

    // The provider fills it whole.
    ledger.confirm_all(&placed.inflight).await?;
    report_credit(&ledger, &eur, "order-1001, filled").await?;
    println!("  owed to the lp   {}", lp_debt(&ledger, &eur).await?);
    println!("  coin alice owns  {}", ledger.balance(ALICE, &btc).await?);
    println!(
        "  coin the lp owes {}",
        ledger.balance(LP_BTC_RECEIVABLE, &btc).await?
    );

    // -- A partial fill --------------------------------------------------------

    // Bob orders 0.03 BTC for 3,000 EUR and the provider fills 60 percent of it.
    // A fill is a confirm of part of each leg, so the same four movements settle
    // at 1,800 EUR and 0.018 BTC. The rest is voided, which returns Bob's euros
    // and the capacity to the accounts that funded them.
    let placed = ledger
        .authorize(order(BOB, ("3000.00", &eur), ("0.03", &btc), "order-1002")?)
        .await?;
    ledger
        .confirm(
            &placed.inflight,
            order(BOB, ("1800.00", &eur), ("0.018", &btc), "order-1002-fill")?,
        )
        .await?;
    ledger.void(&placed.inflight).await?;
    report_credit(&ledger, &eur, "order-1002, 60 percent filled").await?;
    println!("  bob, available   {}", ledger.balance(BOB, &eur).await?);
    println!("  coin bob owns    {}", ledger.balance(BOB, &btc).await?);

    // -- An order the customer cannot fund -------------------------------------

    // Alice orders 0.10 BTC and holds 5,000 EUR. The authorize is refused and
    // parks nothing, so the capacity is untouched too.
    match ledger
        .authorize(order(
            ALICE,
            ("10000.00", &eur),
            ("0.10", &btc),
            "order-1003",
        )?)
        .await
    {
        Err(LedgerError::Selection(e)) => println!("\norder-1003 refused: {e}"),
        Err(other) => println!("\norder-1003 refused for another reason: {other}"),
        Ok(_) => println!("\norder-1003 was authorized, which it should not have been"),
    }

    // A refused authorize creates its holds before it commits, so it leaves them
    // behind empty. They are the desk's to sweep, and an empty account closes.
    let mut swept = 0;
    for hold in ledger.list_open_inflights().await? {
        if !ledger.has_live_postings(hold).await? {
            ledger.close(hold).await?;
            swept += 1;
        }
    }
    println!("  it left {swept} empty holds behind, now closed");
    report_credit(&ledger, &eur, "order-1003, refused").await?;

    // -- An order with no answer -----------------------------------------------

    // The order goes out with a deadline and the provider never answers. The
    // ledger states nothing about it: the euros and the capacity stay parked,
    // which is the only honest record of an unknown outcome. A sweep past the
    // deadline returns them.
    ledger
        .authorize_until(
            order(ALICE, ("2000.00", &eur), ("0.02", &btc), "order-1004")?,
            CLOCK,
        )
        .await?;
    report_credit(&ledger, &eur, "order-1004, awaiting the provider").await?;
    let voided = ledger.expire_due(CLOCK + 1).await?;
    println!("  swept past its deadline: {} order(s)", voided.len());
    report_credit(&ledger, &eur, "order-1004, expired").await?;
    println!("  alice, available {}", ledger.balance(ALICE, &eur).await?);

    // -- Settling the euros ----------------------------------------------------

    // The desk owes 6,800 EUR and wires 4,000 of it. The three legs have three
    // different triggers, so they go into one hold and confirm separately: the
    // cash and the obligation when the wire lands, the capacity when the
    // provider restores the facility. While it is held, the cash has left Bank P
    // and the obligation has left the payable, so a second settlement of the
    // same obligation finds it gone.
    let wire = ledger
        .authorize(settlement(("4000.00", &eur), "settle-2001")?)
        .await?;
    println!("\nsettle-2001, in flight:");
    println!("  at bank p        {}", ledger.balance(BANK_P, &eur).await?);
    println!(
        "  in transit       {}",
        sub_total(&ledger, BANK, &eur).await?
    );
    println!("  owed to the lp   {}", lp_debt(&ledger, &eur).await?);
    report_credit(&ledger, &eur, "settle-2001, in flight").await?;

    // Trading continues while the wire is out, because only the settled slice of
    // capacity is parked.
    let placed = ledger
        .authorize(order(
            ALICE,
            ("1000.00", &eur),
            ("0.01", &btc),
            "order-1005",
        )?)
        .await?;
    ledger.confirm_all(&placed.inflight).await?;
    report_credit(&ledger, &eur, "order-1005, filled mid-settlement").await?;

    // The wire lands. Two legs of the three.
    ledger
        .confirm(
            &wire.inflight,
            TransferBuilder::new()
                .transfer(BANK_P, BANK, ("4000.00", &eur))
                .transfer(LP_EUR_PAYABLE, LP, ("4000.00", &eur))
                .build()?,
        )
        .await?;
    println!("\nsettle-2001, the wire landed:");
    println!("  at bank p        {}", ledger.balance(BANK_P, &eur).await?);
    println!("  owed to the lp   {}", lp_debt(&ledger, &eur).await?);
    report_credit(&ledger, &eur, "settle-2001, paid").await?;

    // The provider restores the facility. The third leg, days later.
    ledger
        .confirm(
            &wire.inflight,
            TransferBuilder::new()
                .transfer(CREDIT_UTILIZED, CREDIT_AVAILABLE, ("4000.00", &eur))
                .build()?,
        )
        .await?;
    report_credit(&ledger, &eur, "settle-2001, facility restored").await?;

    // -- A wire that bounces ----------------------------------------------------

    // The same shape, voided instead of confirmed. The cash returns to Bank P,
    // the obligation returns to the payable, and the capacity returns to
    // utilized. Nothing needs a compensating entry, because nothing was paid.
    let bounced = ledger
        .authorize(settlement(("1000.00", &eur), "settle-2002")?)
        .await?;
    ledger.void(&bounced.inflight).await?;
    println!("\nsettle-2002 bounced and was voided:");
    println!("  at bank p        {}", ledger.balance(BANK_P, &eur).await?);
    println!("  owed to the lp   {}", lp_debt(&ledger, &eur).await?);
    report_credit(&ledger, &eur, "settle-2002, voided").await?;

    // -- Taking delivery of the coin --------------------------------------------

    // The coin entered the ledger as a receivable when each order filled, so a
    // delivery converts the receivable into custody and touches no boundary. It
    // moves no euros, cancels no debt and restores no capacity, which is the
    // provider's side of the agreement and not the desk's.
    ledger
        .transfer(LP_BTC_RECEIVABLE, HOT_WALLET, ("0.03", &btc), "delivery-1")
        .await?;
    ledger
        .transfer(LP_BTC_RECEIVABLE, HOT_WALLET, ("0.04", &btc), "delivery-2")
        .await?;
    ledger
        .transfer(HOT_WALLET, COLD_WALLET, ("0.065", &btc), "sweep-to-cold")
        .await?;
    println!("\nAfter two deliveries and a sweep to cold storage:");
    print_coin(&ledger, &btc).await?;
    report_credit(&ledger, &eur, "after delivery").await?;

    // -- Customer withdrawals -----------------------------------------------------

    // Alice withdraws 0.04 BTC and she owns 0.06. The hot wallet holds 0.005, so
    // the authorize is refused by the wallet's floor before anything is
    // broadcast. Ownership and custody are different questions, and this is
    // where the second one answers no.
    match ledger
        .authorize(withdrawal(
            ALICE,
            HOT_WALLET,
            CHAIN,
            ("0.04", &btc),
            "w-3001",
        )?)
        .await
    {
        Err(LedgerError::Selection(e)) => println!("\nw-3001 refused: {e}"),
        Err(other) => println!("\nw-3001 refused for another reason: {other}"),
        Ok(_) => println!("\nw-3001 was authorized, which it should not have been"),
    }

    // Top the hot wallet up out of cold storage, then the same withdrawal under
    // its own attempt reference. A refused authorize leaves holds behind, so a
    // retry is a new attempt and not a replay of the old one.
    ledger
        .transfer(COLD_WALLET, HOT_WALLET, ("0.05", &btc), "top-up-hot")
        .await?;
    let payout = ledger
        .authorize(withdrawal(
            ALICE,
            HOT_WALLET,
            CHAIN,
            ("0.04", &btc),
            "w-3001-attempt-2",
        )?)
        .await?;
    ledger.confirm_all(&payout.inflight).await?;
    println!("  after the top-up it commits and the coin is broadcast");
    println!("  coin alice owns  {}", ledger.balance(ALICE, &btc).await?);

    // Bob withdraws 1,000 EUR and the bank rejects the payment. The void returns
    // his claim and the cash, and the customer never saw a balance that lied.
    let rejected = ledger
        .authorize(withdrawal(BOB, BANK_P, BANK, ("1000.00", &eur), "w-3002")?)
        .await?;
    ledger.void(&rejected.inflight).await?;
    println!("\nw-3002 was rejected by the bank and voided:");
    println!("  owed to bob      {}", ledger.balance(BOB, &eur).await?);
    println!("  at bank p        {}", ledger.balance(BANK_P, &eur).await?);

    // -- Changing the limit ---------------------------------------------------------

    // A limit change is a transfer on the facility boundary, and the history of
    // the old limit stays in the log. A cut larger than the unused capacity is
    // refused, because the account cannot pay back capacity that orders are
    // using.
    ledger
        .transfer(
            FACILITY,
            CREDIT_AVAILABLE,
            ("200000.00", &eur),
            "limit-raise-1",
        )
        .await?;
    report_credit(&ledger, &eur, "the limit, raised").await?;
    match ledger
        .transfer(
            CREDIT_AVAILABLE,
            FACILITY,
            ("1300000.00", &eur),
            "limit-cut-refused",
        )
        .await
    {
        Err(LedgerError::Selection(e)) => println!("  a cut to 0 is refused: {e}"),
        Err(other) => println!("  refused for another reason: {other}"),
        Ok(_) => println!("  the cut committed, which it should not have"),
    }
    ledger
        .transfer(
            CREDIT_AVAILABLE,
            FACILITY,
            ("196200.00", &eur),
            "limit-cut-1",
        )
        .await?;
    report_credit(&ledger, &eur, "the limit, cut again").await?;

    // -- What the books say now ------------------------------------------------------

    println!("\nCustomer balances:");
    for (label, customer) in [("alice", ALICE), ("bob  ", BOB)] {
        println!(
            "  {label} {:>16} {:>18}",
            ledger.balance(customer, &eur).await?.to_string(),
            ledger.balance(customer, &btc).await?.to_string(),
        );
    }

    println!("\nCounterparty exposure, the provider:");
    println!(
        "  euros the desk owes it  {}",
        lp_debt(&ledger, &eur).await?
    );
    println!(
        "  coin it owes the desk   {}",
        ledger.balance(LP_BTC_RECEIVABLE, &btc).await?
    );

    println!("\nCoin by custody location:");
    print_coin(&ledger, &btc).await?;

    // The hot wallet rests at a float and is the busiest account on the desk.
    // Only the turnover shows that.
    let flow = ledger.turnover(HOT_WALLET, &btc).await?;
    println!("\nThe hot wallet:");
    println!("  rests at  {}", ledger.balance(HOT_WALLET, &btc).await?);
    println!("  took in   {}", flow.credit);
    println!("  paid out  {}", flow.debit);

    // -- Solvency --------------------------------------------------------------------

    // The report names the accounts it sums. The two capacity accounts hold EUR
    // that nobody is owed, so counting them as assets would make the desk look
    // a million euros rich.
    println!("\nSolvency, assets against what the desk owes:");
    let eur_assets = sum(&ledger, &eur, &[BANK_P]).await?;
    let eur_owed = sum(&ledger, &eur, &[ALICE, BOB, LP_EUR_PAYABLE]).await?;
    println!("  EUR held {eur_assets}, owed {eur_owed}");
    assert_eq!(eur_assets, eur_owed, "the euro book is not backed");

    let btc_assets = sum(&ledger, &btc, &[LP_BTC_RECEIVABLE, HOT_WALLET, COLD_WALLET]).await?;
    let btc_owed = sum(&ledger, &btc, &[ALICE, BOB]).await?;
    println!("  BTC held {btc_assets}, owed {btc_owed}");
    assert_eq!(btc_assets, btc_owed, "the coin book is not backed");

    // And the trial balance. Every asset sums to zero across every account,
    // because each entry conserved it. Every hold is drained and closed by now,
    // so the main accounts are the whole set.
    //
    // The ledger will not answer this: a sum across accounts has no shard key,
    // so every read it offers is bounded by one account (ADR-0020).
    let every = [
        BANK,
        CHAIN,
        CLAIMS,
        LP,
        FACILITY,
        BANK_P,
        LP_BTC_RECEIVABLE,
        HOT_WALLET,
        COLD_WALLET,
        CREDIT_AVAILABLE,
        CREDIT_UTILIZED,
        LP_EUR_PAYABLE,
        ALICE,
        BOB,
    ];
    println!("\nTrial balance:");
    for asset in [&eur, &btc] {
        let total = sum(&ledger, asset, &every).await?;
        println!("  {} sums to {}", asset.code, total);
        assert!(total.is_zero(), "{} did not conserve", asset.code);
    }

    // The audit walk crosses every account and every transfer, which is the one
    // read the ledger does not bound (ADR-0031).
    let report = ledger.verify().await?;
    println!(
        "\nThe audit walk: {} transfers, {} live postings, clean: {}",
        report.transfers_checked,
        report.live_postings_checked,
        report.is_clean(),
    );
    assert!(report.is_clean(), "the audit walk found a fault");

    race_for_the_last_slice().await?;

    Ok(())
}

/// Three orders for the last of the capacity, submitted at once on a desk of
/// their own.
///
/// The capacity sits in one posting, so the first order to claim it wins inside
/// the commit transaction and the others come back as `DoubleSpend`. A retry
/// under a new attempt reference then either fits in what is left or is refused.
/// Nothing read a balance to decide, which is why no interleaving can overdraw
/// the facility.
async fn race_for_the_last_slice() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let eur = ledger.asset("EUR", "\u{20ac}", 2).await?;
    let btc = ledger.asset("BTC", "\u{20bf}", 8).await?;

    for id in [BANK, CLAIMS, LP, FACILITY] {
        ledger.create_account(Account::new(id)).await?;
    }
    for id in [BANK_P, LP_BTC_RECEIVABLE, CREDIT_AVAILABLE, CREDIT_UTILIZED] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await?;
    }
    let desks = [20, 21, 22];
    for id in [LP_EUR_PAYABLE, desks[0], desks[1], desks[2]] {
        let mut owed = Account::credit_normal(id);
        owed.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
        ledger.create_account(owed).await?;
    }
    ledger
        .transfer(
            FACILITY,
            CREDIT_AVAILABLE,
            ("1000000.00", &eur),
            "facility-open",
        )
        .await?;
    for desk in desks {
        ledger
            .commit(
                TransferBuilder::new()
                    .transfer(BANK, BANK_P, ("400000.00", &eur))
                    .transfer(CLAIMS, desk, ("400000.00", &eur))
                    .reference(format!("deposit-{desk}"))
                    .build()?,
            )
            .await?;
    }

    println!("\nThree orders of 400,000 EUR against 1,000,000 of capacity:");
    let mut tasks = Vec::new();
    for desk in desks {
        let ledger = ledger.clone();
        let eur = Arc::clone(&eur);
        let btc = Arc::clone(&btc);
        tasks.push(tokio::spawn(async move {
            let intent = order(desk, ("400000.00", &eur), ("4.0", &btc), "race-1")?;
            ledger.authorize(intent).await.map(|_| ())
        }));
    }

    let mut retries = Vec::new();
    let mut reserved = 0;
    let mut refused = 0;
    for (desk, task) in desks.into_iter().zip(tasks) {
        match task.await? {
            Ok(()) => reserved += 1,
            Err(LedgerError::DoubleSpend(_)) => retries.push(desk),
            Err(LedgerError::Selection(_)) => refused += 1,
            Err(other) => return Err(Box::new(other)),
        }
    }
    println!(
        "  {reserved} reserved, {} lost the claim and retried",
        retries.len()
    );

    // The retry is a new attempt and not a replay, because the holds of the
    // failed one are already there under the old reference.
    for desk in retries {
        let intent = order(desk, ("400000.00", &eur), ("4.0", &btc), "race-2")?;
        match ledger.authorize(intent).await {
            Ok(_) => reserved += 1,
            Err(LedgerError::Selection(_)) => refused += 1,
            Err(other) => return Err(Box::new(other)),
        }
    }
    println!("  settled: {reserved} reserved, {refused} refused");
    assert_eq!(reserved, 2, "two orders fit in the facility");
    assert_eq!(refused, 1, "the third one cannot");
    report_credit(&ledger, &eur, "after the race").await?;

    Ok(())
}

/// One order: the customer pays, the capacity is taken, the provider owes the
/// coin, and the customer owns it. Each destination gets its own hold, so one
/// `authorize` of these four movements reserves everything or nothing.
fn order(
    customer: i64,
    price: (&str, &Arc<Asset>),
    quantity: (&str, &Arc<Asset>),
    reference: &str,
) -> Result<Transfer, TransferError> {
    TransferBuilder::new()
        .transfer(customer, LP_EUR_PAYABLE, price)
        .transfer(CREDIT_AVAILABLE, CREDIT_UTILIZED, price)
        .transfer(LP, LP_BTC_RECEIVABLE, quantity)
        .transfer(CLAIMS, customer, quantity)
        .reference(reference)
        .build()
}

/// One settlement: the cash leaves the bank, the obligation is extinguished, and
/// the capacity comes back. Three legs with three triggers, which is why they go
/// into one hold and confirm one at a time.
fn settlement(amount: (&str, &Arc<Asset>), reference: &str) -> Result<Transfer, TransferError> {
    TransferBuilder::new()
        .transfer(BANK_P, BANK, amount)
        .transfer(LP_EUR_PAYABLE, LP, amount)
        .transfer(CREDIT_UTILIZED, CREDIT_AVAILABLE, amount)
        .reference(reference)
        .build()
}

/// One withdrawal: the claim is extinguished and the value leaves custody. Held,
/// so an external failure is a void and not a compensating entry.
fn withdrawal(
    customer: i64,
    from: i64,
    boundary: i64,
    amount: (&str, &Arc<Asset>),
    reference: &str,
) -> Result<Transfer, TransferError> {
    TransferBuilder::new()
        .transfer(customer, CLAIMS, amount)
        .transfer(from, boundary, amount)
        .reference(reference)
        .build()
}

/// The credit line in its four parts, and the identity that must hold over them.
///
/// The authorized limit is the mirror the facility boundary carries, so the
/// identity is per-asset conservation and no code enforces it. A failure here
/// means an entry was wrong, not that a limit was exceeded.
async fn report_credit(
    ledger: &Ledger,
    eur: &Arc<Asset>,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let facility = ledger.balance(FACILITY, eur).await?;
    let available = ledger.balance(CREDIT_AVAILABLE, eur).await?;
    let utilized = ledger.balance(CREDIT_UTILIZED, eur).await?;
    let repaying = sub_total(ledger, CREDIT_AVAILABLE, eur).await?;
    let reserved = sub_total(ledger, CREDIT_UTILIZED, eur).await?;
    let authorized = Amount::checked_net_sum(
        Arc::clone(eur),
        [
            available.clone(),
            repaying.clone(),
            reserved.clone(),
            utilized.clone(),
        ],
    )?;
    assert!(
        authorized.checked_net(&facility)?.is_zero(),
        "the credit identity broke at: {label}",
    );
    println!("\n{label}:");
    println!("  authorized {:>16}", authorized.to_string());
    println!("  available  {:>16}", available.to_string());
    println!("  reserved   {:>16}", reserved.to_string());
    println!("  utilized   {:>16}", utilized.to_string());
    println!("  repaying   {:>16}", repaying.to_string());
    Ok(())
}

/// What the holds of one account still park.
///
/// A hold is a subaccount, and no read ever sums a subaccount into its parent.
/// So the reserved part and the posted part are two reads, and neither can
/// double count the other.
async fn sub_total(
    ledger: &Ledger,
    account: i64,
    asset: &Arc<Asset>,
) -> Result<Amount, LedgerError> {
    let mut total = Amount::zero(Arc::clone(asset));
    for row in ledger.balances(account, asset, None).await? {
        if !row.account.is_main() {
            total = total.checked_net(&row.amount)?;
        }
    }
    Ok(total)
}

/// The euros the desk owes the provider, including any slice reserved for a
/// settlement that is still in flight.
async fn lp_debt(ledger: &Ledger, eur: &Arc<Asset>) -> Result<Amount, LedgerError> {
    let posted = ledger.balance(LP_EUR_PAYABLE, eur).await?;
    let reserved = sub_total(ledger, LP, eur).await?;
    Ok(posted.checked_net(&reserved)?)
}

async fn print_coin(ledger: &Ledger, btc: &Arc<Asset>) -> Result<(), Box<dyn std::error::Error>> {
    for (label, id) in [
        ("owed by the lp", LP_BTC_RECEIVABLE),
        ("hot wallet    ", HOT_WALLET),
        ("cold wallet   ", COLD_WALLET),
    ] {
        println!(
            "  {label} {:>18}",
            ledger.balance(id, btc).await?.to_string()
        );
    }
    Ok(())
}

/// Add one asset's balance across several accounts.
///
/// The ledger offers no read that folds value across accounts, so an application
/// that wants a figure like this adds the per-account reads itself.
async fn sum(ledger: &Ledger, asset: &Arc<Asset>, accounts: &[i64]) -> Result<Amount, LedgerError> {
    let mut total = Amount::zero(Arc::clone(asset));
    for id in accounts {
        total = total.checked_net(&ledger.balance(*id, asset.id).await?)?;
    }
    Ok(total)
}
