//! The invariants of the credit card in `examples/credit_card.rs`.
//!
//! Each test names one claim the chapter makes, so a change that breaks the
//! design breaks a test and not only the printed figures.

#![allow(missing_docs)]

use std::sync::Arc;

use kuatia::prelude::*;

const FUNDING: i64 = 1000;
const INTEREST_INCOME: i64 = 1001;
const LIMIT: i64 = 1002;

const CASH: i64 = 2000;

const CARD: i64 = 7;

const BALANCE: i64 = 0;
const INTEREST: i64 = 1;
const PRINCIPAL_DUE: i64 = 2;
const INTEREST_DUE: i64 = 3;
const AVAILABLE: i64 = 4;

const DAILY_RATE: [u64; 2] = [1, 999];
const MINIMUM_RATE: [u64; 2] = [1, 19];
const MINIMUM_FLOOR: &str = "25.00";

const CARD_LIMIT: &str = "5000.00";

struct Bank {
    ledger: Ledger,
    usd: Arc<Asset>,
}

/// A bank with capital, and one card issued at a limit of 5,000.00 with
/// nothing spent.
async fn setup() -> Bank {
    let ledger = Ledger::new(InMemoryStore::new());
    let usd = ledger.asset("USD", "$", 2).await.unwrap();

    for id in [FUNDING, INTEREST_INCOME, LIMIT] {
        ledger.create_account(Account::new(id)).await.unwrap();
    }
    ledger
        .create_account(Account::debit_must_not_exceed_credit(CASH))
        .await
        .unwrap();
    for sub in [BALANCE, INTEREST, PRINCIPAL_DUE, INTEREST_DUE, AVAILABLE] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit((CARD, sub)))
            .await
            .unwrap();
    }

    ledger
        .transfer(FUNDING, CASH, ("20000.00", &usd), "capital-seed")
        .await
        .unwrap();
    ledger
        .transfer(LIMIT, (CARD, AVAILABLE), (CARD_LIMIT, &usd), "card-7-limit")
        .await
        .unwrap();

    Bank { ledger, usd }
}

/// One purchase: the bank pays the merchant, and the same entry spends the
/// capacity that makes the limit a rule.
async fn purchase(bank: &Bank, amount: &str, reference: &str) -> Result<Receipt, LedgerError> {
    bank.ledger
        .commit(
            TransferBuilder::new()
                .transfer(CASH, (CARD, BALANCE), (amount, &bank.usd))
                .transfer((CARD, AVAILABLE), LIMIT, (amount, &bank.usd))
                .reference(reference)
                .build()
                .expect("the purchase builds"),
        )
        .await
}

/// One day of interest on what the card revolves.
async fn accrue(bank: &Bank, date: ValueDate) -> Option<Amount> {
    let base = bank
        .ledger
        .balance((CARD, BALANCE), &bank.usd)
        .await
        .unwrap();
    let day = allocate(&base, &DAILY_RATE).unwrap().swap_remove(0);
    if day.is_zero() {
        return None;
    }
    bank.ledger
        .commit(
            TransferBuilder::new()
                .transfer(INTEREST_INCOME, (CARD, INTEREST), day.clone())
                .value_date(date)
                .reference(format!("card-7-accrual-{date}"))
                .build()
                .expect("the accrual builds"),
        )
        .await
        .unwrap();
    Some(day)
}

/// What the next statement bills, in its two parts.
async fn minimum_parts(bank: &Bank) -> (Amount, Amount) {
    let balance = bank
        .ledger
        .balance((CARD, BALANCE), &bank.usd)
        .await
        .unwrap();
    let interest = bank
        .ledger
        .balance((CARD, INTEREST), &bank.usd)
        .await
        .unwrap();
    let floor = bank.usd.amount(MINIMUM_FLOOR).unwrap();
    let share = allocate(&balance, &MINIMUM_RATE).unwrap().swap_remove(0);

    let principal = if balance.minor_units() <= floor.minor_units() {
        balance
    } else if share.minor_units() < floor.minor_units() {
        floor
    } else {
        share
    };
    (principal, interest)
}

/// Close a cycle and bill the minimum into the due buckets.
async fn close_statement(bank: &Bank, cycle: &str) -> Amount {
    let (principal, interest) = minimum_parts(bank).await;
    let minimum = principal.checked_add(&interest).unwrap();
    if minimum.is_zero() {
        return minimum;
    }

    let mut builder = TransferBuilder::new();
    if !principal.is_zero() {
        builder = builder.transfer((CARD, BALANCE), (CARD, PRINCIPAL_DUE), principal);
    }
    if !interest.is_zero() {
        builder = builder.transfer((CARD, INTEREST), (CARD, INTEREST_DUE), interest);
    }
    bank.ledger
        .commit(
            builder
                .reference(format!("card-7-statement-{cycle}"))
                .build()
                .expect("the statement builds"),
        )
        .await
        .unwrap();
    minimum
}

/// One payment, applied down the waterfall in a single entry.
async fn pay(bank: &Bank, amount: &str, reference: &str) -> Result<Receipt, LedgerError> {
    let mut left = bank.usd.amount(amount).unwrap();
    let mut principal = Amount::zero(Arc::clone(&bank.usd));
    let mut builder = TransferBuilder::new();

    for (sub, retires_principal) in [
        (INTEREST_DUE, false),
        (PRINCIPAL_DUE, true),
        (INTEREST, false),
        (BALANCE, true),
    ] {
        if left.is_zero() {
            break;
        }
        let owed = bank.ledger.balance((CARD, sub), &bank.usd).await.unwrap();
        if owed.is_zero() {
            continue;
        }
        let part = if owed.minor_units() <= left.minor_units() {
            owed
        } else {
            left.clone()
        };
        left = left.checked_sub(&part).unwrap();
        if retires_principal {
            principal = principal.checked_add(&part).unwrap();
        }
        builder = builder.transfer((CARD, sub), CASH, part);
    }

    if !left.is_zero() {
        builder = builder.transfer((CARD, BALANCE), CASH, left);
    }
    if !principal.is_zero() {
        builder = builder.transfer(LIMIT, (CARD, AVAILABLE), principal);
    }
    bank.ledger
        .commit(
            builder
                .reference(reference)
                .build()
                .expect("the payment builds"),
        )
        .await
}

async fn balance_of(bank: &Bank, sub: i64) -> Amount {
    bank.ledger.balance((CARD, sub), &bank.usd).await.unwrap()
}

/// What the card owes, across every claim bucket.
async fn owed(bank: &Bank) -> Amount {
    let mut parts = Vec::new();
    for sub in [BALANCE, INTEREST, PRINCIPAL_DUE, INTEREST_DUE] {
        parts.push(balance_of(bank, sub).await);
    }
    Amount::checked_net_sum(Arc::clone(&bank.usd), parts).unwrap()
}

/// The capacity identity: what a purchase can touch always adds to the limit.
async fn assert_covers_limit(bank: &Bank, label: &str) {
    let mut parts = Vec::new();
    for sub in [AVAILABLE, BALANCE, PRINCIPAL_DUE] {
        parts.push(balance_of(bank, sub).await);
    }
    let covered = Amount::checked_net_sum(Arc::clone(&bank.usd), parts).unwrap();
    assert_eq!(
        covered,
        bank.usd.amount(CARD_LIMIT).unwrap(),
        "the card no longer covers its limit {label}",
    );
}

/// Every account the fixture owns, so a test can add the whole book.
fn book_accounts() -> Vec<AccountId> {
    let mut all = vec![
        AccountId::new(FUNDING),
        AccountId::new(INTEREST_INCOME),
        AccountId::new(LIMIT),
        AccountId::new(CASH),
    ];
    for sub in [BALANCE, INTEREST, PRINCIPAL_DUE, INTEREST_DUE, AVAILABLE] {
        all.push(AccountId::with_sub(CARD, sub));
    }
    all
}

async fn assert_book_conserves(bank: &Bank, label: &str) {
    let mut total = Amount::zero(Arc::clone(&bank.usd));
    for account in book_accounts() {
        total = total
            .checked_net(&bank.ledger.balance(account, &bank.usd).await.unwrap())
            .unwrap();
    }
    assert!(total.is_zero(), "the book did not balance {label}: {total}");
}

#[tokio::test]
async fn a_purchase_past_the_available_credit_is_refused() {
    let bank = setup().await;
    purchase(&bank, "4900.00", "purchase-a").await.unwrap();

    let cash_before = bank.ledger.balance(CASH, &bank.usd).await.unwrap();
    let attempt = purchase(&bank, "200.00", "purchase-over").await;

    assert!(
        matches!(attempt, Err(LedgerError::Selection(_))),
        "a purchase past the limit must be refused, got {attempt:?}",
    );
    // The refusal is the whole entry, so the merchant is not paid either.
    assert_eq!(
        cash_before,
        bank.ledger.balance(CASH, &bank.usd).await.unwrap(),
    );
    assert_eq!(
        balance_of(&bank, BALANCE).await,
        bank.usd.amount("4900.00").unwrap(),
    );
}

#[tokio::test]
async fn a_purchase_for_the_last_cent_of_the_limit_is_accepted() {
    let bank = setup().await;
    purchase(&bank, "4999.99", "purchase-a").await.unwrap();
    purchase(&bank, "0.01", "purchase-b").await.unwrap();

    assert!(balance_of(&bank, AVAILABLE).await.is_zero());
    assert_eq!(owed(&bank).await, bank.usd.amount(CARD_LIMIT).unwrap());
    assert_covers_limit(&bank, "at the limit").await;
}

#[tokio::test]
async fn the_capacity_identity_survives_every_operation() {
    let bank = setup().await;
    assert_covers_limit(&bank, "at issuance").await;

    purchase(&bank, "2000.00", "purchase-a").await.unwrap();
    assert_covers_limit(&bank, "after a purchase").await;

    let chargeback = purchase(&bank, "150.00", "purchase-b").await.unwrap();
    bank.ledger.reverse(&chargeback.transfer_id).await.unwrap();
    assert_covers_limit(&bank, "after a chargeback").await;

    accrue(&bank, ValueDate::new(2026, 2, 1).unwrap()).await;
    assert_covers_limit(&bank, "after an accrual").await;

    close_statement(&bank, "2026-02").await;
    assert_covers_limit(&bank, "after a statement").await;

    pay(&bank, "120.00", "payment-1").await.unwrap();
    assert_covers_limit(&bank, "after a payment").await;
}

#[tokio::test]
async fn interest_spends_no_capacity() {
    let bank = setup().await;
    purchase(&bank, "5000.00", "purchase-a").await.unwrap();
    pay(&bank, "1000.00", "payment-1").await.unwrap();

    let available_before = balance_of(&bank, AVAILABLE).await;
    for day in 1..=28 {
        accrue(&bank, ValueDate::new(2026, 2, day).unwrap()).await;
    }

    // 0.1 percent a day on 4,000.00 is 4.00, so 28 days is 112.00.
    assert_eq!(
        balance_of(&bank, INTEREST).await,
        bank.usd.amount("112.00").unwrap(),
    );
    assert_eq!(available_before, balance_of(&bank, AVAILABLE).await);

    // The price of that choice: what the card owes passes the limit, and the
    // identity that bounds a purchase is untouched by it.
    let sum = owed(&bank)
        .await
        .checked_add(&balance_of(&bank, AVAILABLE).await)
        .unwrap();
    assert!(sum.minor_units() > bank.usd.amount(CARD_LIMIT).unwrap().minor_units());
    assert_covers_limit(&bank, "after a month of interest").await;
}

#[tokio::test]
async fn a_payment_restores_capacity_for_its_principal_part_only() {
    let bank = setup().await;
    purchase(&bank, "2000.00", "purchase-a").await.unwrap();
    for day in 1..=10 {
        accrue(&bank, ValueDate::new(2026, 2, day).unwrap()).await;
    }
    // 0.1 percent a day on 2,000.00 is 2.00, so ten days is 20.00.
    assert_eq!(
        balance_of(&bank, INTEREST).await,
        bank.usd.amount("20.00").unwrap(),
    );

    let available_before = balance_of(&bank, AVAILABLE).await;
    close_statement(&bank, "2026-02").await;
    // The minimum is 100.00 of principal and the whole 20.00 of interest.
    pay(&bank, "120.00", "payment-1").await.unwrap();

    let restored = balance_of(&bank, AVAILABLE)
        .await
        .checked_sub(&available_before)
        .unwrap();
    assert_eq!(restored, bank.usd.amount("100.00").unwrap());
    assert_covers_limit(&bank, "after a mixed payment").await;
}

#[tokio::test]
async fn a_payment_past_the_whole_debt_is_refused() {
    let bank = setup().await;
    purchase(&bank, "500.00", "purchase-a").await.unwrap();

    let attempt = pay(&bank, "500.01", "payment-over").await;

    assert!(
        matches!(attempt, Err(LedgerError::Selection(_))),
        "a payment past the debt must be refused, got {attempt:?}",
    );
    assert_eq!(
        balance_of(&bank, BALANCE).await,
        bank.usd.amount("500.00").unwrap(),
    );
}

#[tokio::test]
async fn the_minimum_is_the_percentage_or_the_floor() {
    let bank = setup().await;

    purchase(&bank, "400.00", "purchase-a").await.unwrap();
    let (principal, _) = minimum_parts(&bank).await;
    // 5 percent of 400.00 is 20.00, which is under the floor.
    assert_eq!(principal, bank.usd.amount("25.00").unwrap());

    purchase(&bank, "4600.00", "purchase-b").await.unwrap();
    let (principal, _) = minimum_parts(&bank).await;
    // 5 percent of 5,000.00 clears the floor, so the percentage is what bills.
    assert_eq!(principal, bank.usd.amount("250.00").unwrap());
}

#[tokio::test]
async fn the_minimum_carries_every_cent_of_billed_interest() {
    let bank = setup().await;
    purchase(&bank, "1900.00", "purchase-a").await.unwrap();
    for day in 1..=28 {
        accrue(&bank, ValueDate::new(2026, 2, day).unwrap()).await;
    }
    let accrued = balance_of(&bank, INTEREST).await;
    // 0.1 percent a day on 1,900.00 is 1.90, so 28 days is 53.20.
    assert_eq!(accrued, bank.usd.amount("53.20").unwrap());

    let minimum = close_statement(&bank, "2026-02").await;

    assert_eq!(balance_of(&bank, INTEREST_DUE).await, accrued);
    assert!(balance_of(&bank, INTEREST).await.is_zero());
    assert_eq!(
        minimum,
        bank.usd
            .amount("95.00")
            .unwrap()
            .checked_add(&accrued)
            .unwrap(),
    );
}

#[tokio::test]
async fn a_short_payment_is_accepted_and_the_due_buckets_hold_the_shortfall() {
    let bank = setup().await;
    purchase(&bank, "2000.00", "purchase-a").await.unwrap();
    let minimum = close_statement(&bank, "2026-02").await;
    assert_eq!(minimum, bank.usd.amount("100.00").unwrap());

    pay(&bank, "40.00", "payment-short").await.unwrap();

    // The ledger refused nothing, and the record of the shortfall is the bucket
    // rather than a flag an application keeps.
    let still_due = balance_of(&bank, PRINCIPAL_DUE)
        .await
        .checked_add(&balance_of(&bank, INTEREST_DUE).await)
        .unwrap();
    assert_eq!(still_due, bank.usd.amount("60.00").unwrap());
    assert_covers_limit(&bank, "after a short payment").await;
}

#[tokio::test]
async fn an_accrual_on_a_card_that_owes_nothing_posts_nothing() {
    let bank = setup().await;
    purchase(&bank, "500.00", "purchase-a").await.unwrap();
    pay(&bank, "500.00", "payment-1").await.unwrap();

    let before = bank.ledger.verify().await.unwrap().transfers_checked;
    let charged = accrue(&bank, ValueDate::new(2026, 2, 1).unwrap()).await;

    assert!(charged.is_none(), "a paid card is charged nothing");
    assert_eq!(
        before,
        bank.ledger.verify().await.unwrap().transfers_checked,
        "an accrual of nothing must commit no transfer",
    );
}

#[tokio::test]
async fn a_chargeback_hands_the_capacity_back() {
    let bank = setup().await;
    purchase(&bank, "400.00", "purchase-a").await.unwrap();
    let disputed = purchase(&bank, "150.00", "purchase-b").await.unwrap();

    bank.ledger.reverse(&disputed.transfer_id).await.unwrap();

    // One call moved both legs back, so no compensating entry carried the
    // capacity on its own.
    assert_eq!(
        balance_of(&bank, BALANCE).await,
        bank.usd.amount("400.00").unwrap(),
    );
    assert_eq!(
        balance_of(&bank, AVAILABLE).await,
        bank.usd.amount("4600.00").unwrap(),
    );
    assert_covers_limit(&bank, "after a chargeback").await;
    assert_book_conserves(&bank, "after a chargeback").await;
}

#[tokio::test]
async fn the_book_conserves_and_the_audit_walk_is_clean() {
    let bank = setup().await;
    purchase(&bank, "2000.00", "purchase-a").await.unwrap();
    close_statement(&bank, "2026-01").await;
    pay(&bank, "100.00", "payment-1").await.unwrap();
    for day in 1..=28 {
        accrue(&bank, ValueDate::new(2026, 2, day).unwrap()).await;
    }
    close_statement(&bank, "2026-02").await;
    pay(&bank, "148.20", "payment-2").await.unwrap();

    assert_book_conserves(&bank, "at the end of two cycles").await;

    // What the bank holds must equal what funded it, and both sides come from
    // account-scoped reads that the application adds itself (ADR-0020).
    let held = Amount::checked_net_sum(
        Arc::clone(&bank.usd),
        [
            bank.ledger.balance(CASH, &bank.usd).await.unwrap(),
            owed(&bank).await,
        ],
    )
    .unwrap();
    let funded = Amount::checked_net_sum(
        Arc::clone(&bank.usd),
        [
            bank.ledger
                .balance(FUNDING, &bank.usd)
                .await
                .unwrap()
                .reversed(),
            bank.ledger
                .balance(INTEREST_INCOME, &bank.usd)
                .await
                .unwrap()
                .reversed(),
        ],
    )
    .unwrap();
    assert_eq!(held, funded, "the bank is exactly backed");

    let report = bank.ledger.verify().await.unwrap();
    assert!(report.is_clean(), "the audit walk found a fault");
}
