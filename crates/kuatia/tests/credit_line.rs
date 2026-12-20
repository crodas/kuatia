//! The invariants of the credit-line desk in `examples/credit_line.rs`.
//!
//! Each test names one claim the chapter makes, so a change that breaks the
//! design breaks a test and not only the printed figures.

#![allow(missing_docs)]

use std::sync::Arc;

use kuatia::prelude::*;

const BANK: i64 = 1000;
const CHAIN: i64 = 1001;
const CLAIMS: i64 = 1002;
const LP: i64 = 1003;
const FACILITY: i64 = 1004;

const BANK_P: i64 = 2000;
const LP_BTC_RECEIVABLE: i64 = 2001;
const HOT_WALLET: i64 = 2002;
const COLD_WALLET: i64 = 2003;

const CREDIT_AVAILABLE: i64 = 2100;
const CREDIT_UTILIZED: i64 = 2101;

const LP_EUR_PAYABLE: i64 = 3000;
const ALICE: i64 = 10;
const BOB: i64 = 11;
const WHALE: i64 = 12;

struct Desk {
    ledger: Ledger,
    eur: Arc<Asset>,
    btc: Arc<Asset>,
}

/// A desk with the facility open at 1,000,000 and three funded customers.
async fn setup() -> Desk {
    let ledger = Ledger::new(InMemoryStore::new());
    let eur = ledger.asset("EUR", "\u{20ac}", 2).await.unwrap();
    let btc = ledger.asset("BTC", "\u{20bf}", 8).await.unwrap();

    for id in [BANK, CHAIN, CLAIMS, LP, FACILITY] {
        ledger.create_account(Account::new(id)).await.unwrap();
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
            .await
            .unwrap();
    }
    for id in [LP_EUR_PAYABLE, ALICE, BOB, WHALE] {
        let mut owed = Account::credit_normal(id);
        owed.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
        ledger.create_account(owed).await.unwrap();
    }

    ledger
        .transfer(
            FACILITY,
            CREDIT_AVAILABLE,
            ("1000000.00", &eur),
            "facility-open",
        )
        .await
        .unwrap();

    let desk = Desk { ledger, eur, btc };
    for (customer, amount) in [(ALICE, "10000.00"), (BOB, "3000.00"), (WHALE, "2000000.00")] {
        deposit(&desk, customer, amount).await;
    }
    desk
}

async fn deposit(desk: &Desk, customer: i64, amount: &str) {
    desk.ledger
        .commit(
            TransferBuilder::new()
                .transfer(BANK, BANK_P, (amount, &desk.eur))
                .transfer(CLAIMS, customer, (amount, &desk.eur))
                .reference(format!("deposit-{customer}-{amount}"))
                .build()
                .unwrap(),
        )
        .await
        .unwrap();
}

fn order(desk: &Desk, customer: i64, price: &str, quantity: &str, reference: &str) -> Transfer {
    TransferBuilder::new()
        .transfer(customer, LP_EUR_PAYABLE, (price, &desk.eur))
        .transfer(CREDIT_AVAILABLE, CREDIT_UTILIZED, (price, &desk.eur))
        .transfer(LP, LP_BTC_RECEIVABLE, (quantity, &desk.btc))
        .transfer(CLAIMS, customer, (quantity, &desk.btc))
        .reference(reference)
        .build()
        .unwrap()
}

fn settlement(desk: &Desk, amount: &str, reference: &str) -> Transfer {
    TransferBuilder::new()
        .transfer(BANK_P, BANK, (amount, &desk.eur))
        .transfer(LP_EUR_PAYABLE, LP, (amount, &desk.eur))
        .transfer(CREDIT_UTILIZED, CREDIT_AVAILABLE, (amount, &desk.eur))
        .reference(reference)
        .build()
        .unwrap()
}

async fn sub_total(desk: &Desk, account: i64, asset: &Arc<Asset>) -> Amount {
    let mut total = Amount::zero(Arc::clone(asset));
    for row in desk
        .ledger
        .balances(account, asset, None)
        .await
        .unwrap()
        .into_iter()
        .filter(|row| !row.account.is_main())
    {
        total = total.checked_net(&row.amount).unwrap();
    }
    total
}

/// The four parts of the facility: available, repaying, reserved, utilized.
async fn credit(desk: &Desk) -> [Amount; 4] {
    [
        desk.ledger
            .balance(CREDIT_AVAILABLE, &desk.eur)
            .await
            .unwrap(),
        sub_total(desk, CREDIT_AVAILABLE, &desk.eur).await,
        sub_total(desk, CREDIT_UTILIZED, &desk.eur).await,
        desk.ledger
            .balance(CREDIT_UTILIZED, &desk.eur)
            .await
            .unwrap(),
    ]
}

/// The whole of the limit: `authorized = available + repaying + reserved +
/// utilized`, checked against the mirror the facility boundary carries.
async fn assert_identity(desk: &Desk, phase: &str) {
    let facility = desk.ledger.balance(FACILITY, &desk.eur).await.unwrap();
    let authorized = Amount::checked_net_sum(Arc::clone(&desk.eur), credit(desk).await).unwrap();
    assert!(
        authorized.checked_net(&facility).unwrap().is_zero(),
        "the credit identity broke at {phase}",
    );
    assert!(
        authorized.direction().is_credit(),
        "the authorized limit went negative at {phase}",
    );
}

async fn sum(desk: &Desk, asset: &Arc<Asset>, accounts: &[i64]) -> Amount {
    let mut total = Amount::zero(Arc::clone(asset));
    for id in accounts {
        total = total
            .checked_net(&desk.ledger.balance(*id, asset.id).await.unwrap())
            .unwrap();
    }
    total
}

#[tokio::test]
async fn the_credit_identity_holds_through_every_phase() {
    let desk = setup().await;
    assert_identity(&desk, "opened").await;

    let placed = desk
        .ledger
        .authorize(order(&desk, ALICE, "5000.00", "0.05", "order-1"))
        .await
        .unwrap();
    assert_identity(&desk, "reserved").await;
    desk.ledger.confirm_all(&placed.inflight).await.unwrap();
    assert_identity(&desk, "filled").await;

    let placed = desk
        .ledger
        .authorize(order(&desk, BOB, "3000.00", "0.03", "order-2"))
        .await
        .unwrap();
    desk.ledger
        .confirm(
            &placed.inflight,
            order(&desk, BOB, "1800.00", "0.018", "order-2-fill"),
        )
        .await
        .unwrap();
    assert_identity(&desk, "partly filled").await;
    desk.ledger.void(&placed.inflight).await.unwrap();
    assert_identity(&desk, "remainder voided").await;

    let wire = desk
        .ledger
        .authorize(settlement(&desk, "4000.00", "settle-1"))
        .await
        .unwrap();
    assert_identity(&desk, "settlement in flight").await;
    desk.ledger.confirm_all(&wire.inflight).await.unwrap();
    assert_identity(&desk, "settled").await;

    let bounced = desk
        .ledger
        .authorize(settlement(&desk, "1000.00", "settle-2"))
        .await
        .unwrap();
    desk.ledger.void(&bounced.inflight).await.unwrap();
    assert_identity(&desk, "bounced").await;
}

#[tokio::test]
async fn an_order_past_the_limit_is_refused_and_parks_nothing() {
    let desk = setup().await;
    let before = credit(&desk).await;

    let outcome = desk
        .ledger
        .authorize(order(&desk, WHALE, "1500000.00", "15.0", "order-big"))
        .await;

    assert!(
        matches!(outcome, Err(LedgerError::Selection(_))),
        "an order past the limit must be refused, got {outcome:?}",
    );
    assert_eq!(before, credit(&desk).await, "a refusal parked capacity");
    assert_identity(&desk, "refused").await;
}

#[tokio::test]
async fn a_reserved_obligation_cannot_be_settled_twice() {
    let desk = setup().await;
    let placed = desk
        .ledger
        .authorize(order(&desk, ALICE, "5000.00", "0.05", "order-1"))
        .await
        .unwrap();
    desk.ledger.confirm_all(&placed.inflight).await.unwrap();

    desk.ledger
        .authorize(settlement(&desk, "5000.00", "settle-1"))
        .await
        .unwrap();
    let again = desk
        .ledger
        .authorize(settlement(&desk, "5000.00", "settle-1-again"))
        .await;

    assert!(
        matches!(again, Err(LedgerError::Selection(_))),
        "the same obligation was settled twice, got {again:?}",
    );
}

#[tokio::test]
async fn a_confirm_cannot_exceed_the_authorization() {
    let desk = setup().await;
    let placed = desk
        .ledger
        .authorize(order(&desk, ALICE, "5000.00", "0.05", "order-1"))
        .await
        .unwrap();

    let outcome = desk
        .ledger
        .confirm(
            &placed.inflight,
            order(&desk, ALICE, "6000.00", "0.06", "order-1-overfill"),
        )
        .await;

    assert!(outcome.is_err(), "a hold paid out more than it held");
    assert_identity(&desk, "over-confirmed").await;
}

#[tokio::test]
async fn a_duplicate_notification_is_a_replay() {
    let desk = setup().await;
    let wire = TransferBuilder::new()
        .transfer(BANK, BANK_P, ("250.00", &desk.eur))
        .transfer(CLAIMS, ALICE, ("250.00", &desk.eur))
        .reference("deposit-alice-w2")
        .build()
        .unwrap();

    let first = desk.ledger.commit(wire.clone()).await.unwrap();
    let after_first = desk.ledger.balance(ALICE, &desk.eur).await.unwrap();
    let second = desk.ledger.commit(wire).await.unwrap();

    assert_eq!(first.transfer_id, second.transfer_id);
    assert_eq!(
        after_first,
        desk.ledger.balance(ALICE, &desk.eur).await.unwrap(),
        "a duplicate notification posted twice",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_reservations_cannot_overdraw_the_facility() {
    let desk = setup().await;
    for customer in [ALICE, BOB] {
        deposit(&desk, customer, "500000.00").await;
    }

    let mut tasks = Vec::new();
    for (n, customer) in [ALICE, BOB, WHALE].into_iter().enumerate() {
        let ledger = desk.ledger.clone();
        let intent = order(&desk, customer, "400000.00", "4.0", &format!("race-{n}"));
        tasks.push(tokio::spawn(async move { ledger.authorize(intent).await }));
    }

    let mut reserved = 0;
    for task in tasks {
        if task.await.unwrap().is_ok() {
            reserved += 1;
        }
    }

    assert!(
        reserved <= 2,
        "{reserved} orders of 400,000 fit in a facility of 1,000,000",
    );
    assert_identity(&desk, "after the race").await;
}

#[tokio::test]
async fn a_void_returns_the_euros_and_the_capacity_and_leaves_no_claim() {
    let desk = setup().await;
    let before = desk.ledger.balance(ALICE, &desk.eur).await.unwrap();

    let placed = desk
        .ledger
        .authorize(order(&desk, ALICE, "5000.00", "0.05", "order-1"))
        .await
        .unwrap();
    desk.ledger.void(&placed.inflight).await.unwrap();

    assert_eq!(before, desk.ledger.balance(ALICE, &desk.eur).await.unwrap());
    assert!(
        desk.ledger
            .balance(ALICE, &desk.btc)
            .await
            .unwrap()
            .is_zero(),
        "a voided order left a coin claim behind",
    );
    assert!(
        desk.ledger
            .balance(LP_EUR_PAYABLE, &desk.eur)
            .await
            .unwrap()
            .is_zero(),
        "a voided order left a debt behind",
    );
    assert_identity(&desk, "voided").await;
}

#[tokio::test]
async fn a_delivery_changes_neither_the_debt_nor_the_capacity() {
    let desk = setup().await;
    let placed = desk
        .ledger
        .authorize(order(&desk, ALICE, "5000.00", "0.05", "order-1"))
        .await
        .unwrap();
    desk.ledger.confirm_all(&placed.inflight).await.unwrap();
    let debt = desk
        .ledger
        .balance(LP_EUR_PAYABLE, &desk.eur)
        .await
        .unwrap();
    let before = credit(&desk).await;

    desk.ledger
        .transfer(
            LP_BTC_RECEIVABLE,
            HOT_WALLET,
            ("0.05", &desk.btc),
            "delivery-1",
        )
        .await
        .unwrap();
    desk.ledger
        .transfer(HOT_WALLET, COLD_WALLET, ("0.04", &desk.btc), "sweep")
        .await
        .unwrap();

    assert_eq!(
        debt,
        desk.ledger
            .balance(LP_EUR_PAYABLE, &desk.eur)
            .await
            .unwrap(),
        "taking delivery paid off a euro debt",
    );
    assert_eq!(
        before,
        credit(&desk).await,
        "taking delivery moved capacity"
    );
    assert_eq!(
        desk.ledger.balance(ALICE, &desk.btc).await.unwrap(),
        desk.btc.amount("0.05").unwrap(),
        "custody moved what the customer owns",
    );
}

#[tokio::test]
async fn the_desk_stays_backed_and_the_walk_stays_clean() {
    let desk = setup().await;
    let placed = desk
        .ledger
        .authorize(order(&desk, ALICE, "5000.00", "0.05", "order-1"))
        .await
        .unwrap();
    desk.ledger.confirm_all(&placed.inflight).await.unwrap();
    let placed = desk
        .ledger
        .authorize(order(&desk, BOB, "3000.00", "0.03", "order-2"))
        .await
        .unwrap();
    desk.ledger
        .confirm(
            &placed.inflight,
            order(&desk, BOB, "1800.00", "0.018", "order-2-fill"),
        )
        .await
        .unwrap();
    desk.ledger.void(&placed.inflight).await.unwrap();
    let wire = desk
        .ledger
        .authorize(settlement(&desk, "4000.00", "settle-1"))
        .await
        .unwrap();
    desk.ledger.confirm_all(&wire.inflight).await.unwrap();
    desk.ledger
        .transfer(
            LP_BTC_RECEIVABLE,
            HOT_WALLET,
            ("0.06", &desk.btc),
            "delivery-1",
        )
        .await
        .unwrap();

    assert_eq!(
        sum(&desk, &desk.eur, &[BANK_P]).await,
        sum(&desk, &desk.eur, &[ALICE, BOB, WHALE, LP_EUR_PAYABLE]).await,
        "the euro book is not backed",
    );
    assert_eq!(
        sum(
            &desk,
            &desk.btc,
            &[LP_BTC_RECEIVABLE, HOT_WALLET, COLD_WALLET],
        )
        .await,
        sum(&desk, &desk.btc, &[ALICE, BOB]).await,
        "the coin book is not backed",
    );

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
        WHALE,
    ];
    for asset in [&desk.eur, &desk.btc] {
        assert!(
            sum(&desk, asset, &every).await.is_zero(),
            "{} did not conserve",
            asset.code,
        );
    }

    assert!(
        desk.ledger.verify().await.unwrap().is_clean(),
        "the audit walk found a fault",
    );
}
