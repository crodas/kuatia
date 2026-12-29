//! The invariants of the term loan in `examples/loan.rs`.
//!
//! Each test names one claim the chapter makes, so a change that breaks the
//! design breaks a test and not only the printed figures.

#![allow(missing_docs)]

use std::sync::Arc;

use kuatia::prelude::*;

const FUNDING: i64 = 1000;
const INTEREST_INCOME: i64 = 1001;
const PROVISION_EXPENSE: i64 = 1002;
const LOSS: i64 = 1003;
const FACILITY: i64 = 1004;

const CASH: i64 = 2000;
const SUSPENSE: i64 = 2100;

const LOAN_7: i64 = 7;
const LOAN_8: i64 = 8;

const PRINCIPAL: i64 = 0;
const INTEREST: i64 = 1;
const PAST_DUE: i64 = 2;
const ALLOWANCE: i64 = 3;
const UNDRAWN: i64 = 4;

const RECEIPT: i64 = 99;

struct Lender {
    ledger: Ledger,
    eur: Arc<Asset>,
}

/// A lender with capital, loan 7 committed at 120,000 and drawn at 100,000, and
/// loan 8 open with no commitment and nothing drawn.
async fn setup() -> Lender {
    let ledger = Ledger::new(InMemoryStore::new());
    let eur = ledger.asset("EUR", "\u{20ac}", 2).await.unwrap();

    for id in [FUNDING, INTEREST_INCOME, PROVISION_EXPENSE, LOSS, FACILITY] {
        ledger.create_account(Account::new(id)).await.unwrap();
    }
    ledger
        .create_account(Account::debit_must_not_exceed_credit(CASH))
        .await
        .unwrap();
    ledger
        .create_account(Account::credit_must_not_exceed_debit((SUSPENSE, RECEIPT)))
        .await
        .unwrap();

    for loan in [LOAN_7, LOAN_8] {
        for sub in [PRINCIPAL, INTEREST, PAST_DUE] {
            ledger
                .create_account(Account::debit_must_not_exceed_credit((loan, sub)))
                .await
                .unwrap();
        }
        ledger
            .create_account(Account::credit_must_not_exceed_debit((loan, ALLOWANCE)))
            .await
            .unwrap();
    }
    ledger
        .create_account(Account::debit_must_not_exceed_credit((LOAN_7, UNDRAWN)))
        .await
        .unwrap();

    ledger
        .transfer(FUNDING, CASH, ("500000.00", &eur), "capital-seed")
        .await
        .unwrap();
    ledger
        .transfer(
            FACILITY,
            (LOAN_7, UNDRAWN),
            ("120000.00", &eur),
            "loan-7-commitment",
        )
        .await
        .unwrap();
    draw(&ledger, &eur, "100000.00", "loan-7-draw-1")
        .await
        .unwrap();

    Lender { ledger, eur }
}

/// One draw on loan 7: cash becomes a claim, and the commitment loses capacity.
async fn draw(
    ledger: &Ledger,
    eur: &Arc<Asset>,
    amount: &str,
    reference: &str,
) -> Result<Receipt, LedgerError> {
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(CASH, LOAN_7, (amount, eur))
                .transfer((LOAN_7, UNDRAWN), FACILITY, (amount, eur))
                .reference(reference)
                .build()
                .expect("the draw builds"),
        )
        .await
}

/// Every account the fixture owns, so a test can add the whole book.
fn book_accounts() -> Vec<AccountId> {
    let mut all = vec![
        AccountId::new(FUNDING),
        AccountId::new(INTEREST_INCOME),
        AccountId::new(PROVISION_EXPENSE),
        AccountId::new(LOSS),
        AccountId::new(FACILITY),
        AccountId::new(CASH),
        AccountId::with_sub(SUSPENSE, RECEIPT),
        AccountId::with_sub(LOAN_7, UNDRAWN),
    ];
    for loan in [LOAN_7, LOAN_8] {
        for sub in [PRINCIPAL, INTEREST, PAST_DUE, ALLOWANCE] {
            all.push(AccountId::with_sub(loan, sub));
        }
    }
    all
}

/// The balances of every account in the book, added.
///
/// Every envelope conserves, so the figure is zero after any sequence of
/// commits. A hold adds a subaccount this list does not name, so a test that
/// authorizes must not call this.
async fn book_total(ledger: &Ledger, eur: &Arc<Asset>) -> Amount {
    let mut total = Amount::zero(Arc::clone(eur));
    for account in book_accounts() {
        total = total
            .checked_net(&ledger.balance(account, eur).await.unwrap())
            .unwrap();
    }
    total
}

#[tokio::test]
async fn the_book_stays_balanced_through_every_phase() {
    let Lender { ledger, eur } = setup().await;
    assert!(book_total(&ledger, &eur).await.is_zero(), "after the draw");

    ledger
        .transfer(
            INTEREST_INCOME,
            (LOAN_7, INTEREST),
            ("600.00", &eur),
            "accrual",
        )
        .await
        .unwrap();
    assert!(
        book_total(&ledger, &eur).await.is_zero(),
        "after an accrual"
    );

    ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_7, INTEREST), CASH, ("600.00", &eur))
                .transfer(LOAN_7, CASH, ("9400.00", &eur))
                .reference("instalment-1")
                .build()
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        book_total(&ledger, &eur).await.is_zero(),
        "after an instalment"
    );

    ledger
        .transfer(LOAN_7, (LOAN_7, PAST_DUE), ("5000.00", &eur), "aged-30")
        .await
        .unwrap();
    ledger
        .transfer(
            (LOAN_7, ALLOWANCE),
            PROVISION_EXPENSE,
            ("5000.00", &eur),
            "provision",
        )
        .await
        .unwrap();
    assert!(
        book_total(&ledger, &eur).await.is_zero(),
        "after a provision"
    );

    ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_7, PAST_DUE), LOSS, ("5000.00", &eur))
                .transfer(PROVISION_EXPENSE, (LOAN_7, ALLOWANCE), ("5000.00", &eur))
                .reference("write-off")
                .build()
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        book_total(&ledger, &eur).await.is_zero(),
        "after a write-off"
    );
}

#[tokio::test]
async fn a_disbursement_the_lender_cannot_fund_is_refused() {
    let Lender { ledger, eur } = setup().await;
    let cash_before = ledger.balance(CASH, &eur).await.unwrap();

    // The commitment covers it and the cash does not, so the floor on cash is
    // the one that refuses.
    let outcome = ledger
        .commit(
            TransferBuilder::new()
                .transfer(CASH, LOAN_8, ("400001.00", &eur))
                .reference("loan-8-oversized-draw")
                .build()
                .unwrap(),
        )
        .await;

    assert!(
        matches!(outcome, Err(LedgerError::Selection(_))),
        "expected a selection failure, got {outcome:?}"
    );
    assert_eq!(
        cash_before,
        ledger.balance(CASH, &eur).await.unwrap(),
        "a refused disbursement moves no cash",
    );
    assert!(
        ledger.balance(LOAN_8, &eur).await.unwrap().is_zero(),
        "a refused disbursement creates no claim",
    );
}

#[tokio::test]
async fn a_draw_past_the_commitment_is_refused() {
    let Lender { ledger, eur } = setup().await;
    let cash_before = ledger.balance(CASH, &eur).await.unwrap();

    draw(&ledger, &eur, "20000.00", "loan-7-draw-2")
        .await
        .unwrap();
    assert!(
        ledger
            .balance((LOAN_7, UNDRAWN), &eur)
            .await
            .unwrap()
            .is_zero(),
        "the commitment is exhausted",
    );

    let outcome = draw(&ledger, &eur, "1.00", "loan-7-draw-3").await;
    assert!(
        matches!(outcome, Err(LedgerError::Selection(_))),
        "expected a selection failure, got {outcome:?}"
    );
    assert_eq!(
        cash_before
            .checked_sub(&eur.amount("20000.00").unwrap())
            .unwrap(),
        ledger.balance(CASH, &eur).await.unwrap(),
        "only the draw that fit left the cash account",
    );
}

#[tokio::test]
async fn an_instalment_past_what_is_owed_posts_no_cash() {
    let Lender { ledger, eur } = setup().await;
    ledger
        .transfer(
            INTEREST_INCOME,
            (LOAN_7, INTEREST),
            ("600.00", &eur),
            "accrual",
        )
        .await
        .unwrap();
    let cash_before = ledger.balance(CASH, &eur).await.unwrap();

    // One cent more interest than accrued. The principal movement is fundable
    // and lands nothing anyway, because the entry is one transaction.
    let outcome = ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_7, INTEREST), CASH, ("600.01", &eur))
                .transfer(LOAN_7, CASH, ("9400.00", &eur))
                .reference("instalment-mis-allocated")
                .build()
                .unwrap(),
        )
        .await;

    assert!(
        matches!(outcome, Err(LedgerError::Selection(_))),
        "expected a selection failure, got {outcome:?}"
    );
    assert_eq!(
        cash_before,
        ledger.balance(CASH, &eur).await.unwrap(),
        "a refused instalment lands no cash",
    );
    assert_eq!(
        eur.amount("600.00").unwrap(),
        ledger.balance((LOAN_7, INTEREST), &eur).await.unwrap(),
        "and retires no interest",
    );
    assert_eq!(
        eur.amount("100000.00").unwrap(),
        ledger.balance(LOAN_7, &eur).await.unwrap(),
        "and retires no principal",
    );
}

#[tokio::test]
async fn an_application_past_the_receipt_is_refused() {
    let Lender { ledger, eur } = setup().await;
    ledger
        .transfer(
            (SUSPENSE, RECEIPT),
            CASH,
            ("10000.00", &eur),
            "receipt-arrived",
        )
        .await
        .unwrap();

    // The suspense may create no credit leg, so it covers an application by
    // consuming the debit leg it issued on arrival. There is nothing to mint.
    let outcome = ledger
        .transfer(
            LOAN_7,
            (SUSPENSE, RECEIPT),
            ("10000.01", &eur),
            "over-applied",
        )
        .await;

    assert!(
        matches!(outcome, Err(LedgerError::Selection(_))),
        "expected a selection failure, got {outcome:?}"
    );
    assert_eq!(
        eur.amount("10000.00").unwrap().into_debit(),
        ledger.balance((SUSPENSE, RECEIPT), &eur).await.unwrap(),
        "the receipt is untouched",
    );
}

#[tokio::test]
async fn an_overpayment_is_the_remainder_in_the_suspense() {
    let Lender { ledger, eur } = setup().await;
    ledger
        .transfer(
            (SUSPENSE, RECEIPT),
            CASH,
            ("10500.00", &eur),
            "receipt-arrived",
        )
        .await
        .unwrap();
    let cash_after_arrival = ledger.balance(CASH, &eur).await.unwrap();

    ledger
        .transfer(LOAN_7, (SUSPENSE, RECEIPT), ("10000.00", &eur), "applied")
        .await
        .unwrap();

    assert_eq!(
        eur.amount("500.00").unwrap().into_debit(),
        ledger.balance((SUSPENSE, RECEIPT), &eur).await.unwrap(),
        "the overpayment needs no account of its own",
    );
    assert_eq!(
        cash_after_arrival,
        ledger.balance(CASH, &eur).await.unwrap(),
        "applying a receipt touches no cash, because the arrival already did",
    );
    assert_eq!(
        eur.amount("90000.00").unwrap(),
        ledger.balance(LOAN_7, &eur).await.unwrap(),
        "and the claim fell by what was applied",
    );
    assert!(
        ledger.has_live_postings((SUSPENSE, RECEIPT)).await.unwrap(),
        "a receipt with a remainder is not finished",
    );
}

#[tokio::test]
async fn a_release_past_the_provision_is_refused() {
    let Lender { ledger, eur } = setup().await;
    ledger
        .transfer(
            (LOAN_7, ALLOWANCE),
            PROVISION_EXPENSE,
            ("5000.00", &eur),
            "provision",
        )
        .await
        .unwrap();

    ledger
        .transfer(
            PROVISION_EXPENSE,
            (LOAN_7, ALLOWANCE),
            ("5000.00", &eur),
            "release",
        )
        .await
        .unwrap();
    assert!(
        ledger
            .balance((LOAN_7, ALLOWANCE), &eur)
            .await
            .unwrap()
            .is_zero(),
        "the provision is spent",
    );

    let outcome = ledger
        .transfer(
            PROVISION_EXPENSE,
            (LOAN_7, ALLOWANCE),
            ("0.01", &eur),
            "release-again",
        )
        .await;
    assert!(
        matches!(outcome, Err(LedgerError::Selection(_))),
        "expected a selection failure, got {outcome:?}"
    );
}

#[tokio::test]
async fn a_duplicate_disbursement_is_already_inflight() {
    let Lender { ledger, eur } = setup().await;

    // A content address covers the resolved envelope, so a retry that selects
    // other postings hashes differently and posts again. A hold keys on the
    // submitted transfer instead, which is what makes it the dedup key.
    let request = TransferBuilder::new()
        .transfer(CASH, LOAN_8, ("50000.00", &eur))
        .reference("loan-8-draw-1")
        .build()
        .unwrap();

    let placed = ledger.authorize(request.clone()).await.unwrap();
    let again = ledger.authorize(request).await;
    assert!(
        matches!(again, Err(LedgerError::InflightAlreadyOpen(_))),
        "expected the hold to refuse the duplicate, got {again:?}"
    );

    ledger.confirm_all(&placed.inflight).await.unwrap();
    assert_eq!(
        eur.amount("50000.00").unwrap(),
        ledger.balance(LOAN_8, &eur).await.unwrap(),
        "the loan is drawn exactly once",
    );
}

#[tokio::test]
async fn aging_changes_the_bucket_and_not_the_total() {
    let Lender { ledger, eur } = setup().await;
    let cash_before = ledger.balance(CASH, &eur).await.unwrap();

    ledger
        .transfer(LOAN_7, (LOAN_7, PAST_DUE), ("9400.00", &eur), "aged-30")
        .await
        .unwrap();

    assert_eq!(
        eur.amount("90600.00").unwrap(),
        ledger.balance(LOAN_7, &eur).await.unwrap()
    );
    assert_eq!(
        eur.amount("9400.00").unwrap(),
        ledger.balance((LOAN_7, PAST_DUE), &eur).await.unwrap()
    );
    assert_eq!(
        cash_before,
        ledger.balance(CASH, &eur).await.unwrap(),
        "a reclassification moves no cash",
    );
    assert!(
        book_total(&ledger, &eur).await.is_zero(),
        "and takes nothing in or out of the book",
    );

    // The debit side of a turnover says value left the bucket and never why.
    // The aging reads there exactly as a collection would.
    let flow = ledger.turnover(LOAN_7, &eur).await.unwrap();
    assert_eq!(eur.amount("9400.00").unwrap().into_debit(), flow.debit);
}

#[tokio::test]
async fn one_loan_statement_ignores_the_other() {
    let Lender { ledger, eur } = setup().await;
    ledger
        .transfer(CASH, LOAN_8, ("50000.00", &eur), "loan-8-draw-1")
        .await
        .unwrap();
    ledger
        .transfer(
            INTEREST_INCOME,
            (LOAN_8, INTEREST),
            ("300.00", &eur),
            "loan-8-accrual",
        )
        .await
        .unwrap();

    // One base id, one statement. No read folds the two loans together, and the
    // buckets of one are invisible to the other.
    let rows = ledger.balances(LOAN_8, &eur, None).await.unwrap();
    let principal = rows
        .iter()
        .find(|row| row.account.is_main())
        .expect("loan 8 holds its principal on the main account");
    assert_eq!(eur.amount("50000.00").unwrap(), principal.amount);

    assert_eq!(
        eur.amount("100000.00").unwrap(),
        ledger.balance(LOAN_7, &eur).await.unwrap(),
        "loan 7 did not move",
    );
    assert!(
        ledger
            .balance((LOAN_7, INTEREST), &eur)
            .await
            .unwrap()
            .is_zero(),
        "and took none of loan 8's interest",
    );
}

#[tokio::test]
async fn a_compaction_forfeits_the_reversal() {
    let Lender { ledger, eur } = setup().await;

    let mut accruals = Vec::new();
    for day in 1..=3 {
        accruals.push(
            ledger
                .commit(
                    TransferBuilder::new()
                        .transfer(INTEREST_INCOME, (LOAN_7, INTEREST), ("20.00", &eur))
                        .value_date(ValueDate::new(2026, 1, day).unwrap())
                        .reference(format!("accrual-{day}"))
                        .build()
                        .unwrap(),
                )
                .await
                .unwrap(),
        );
    }

    // The income boundary minted a debit leg per accrual and nothing consumes
    // them, which is the growth compaction exists for (ADR-0021).
    let folded = ledger.compact(INTEREST_INCOME, &eur).await.unwrap();
    assert!(folded.is_some(), "three legs fold into one");

    // The fold spent the legs those accruals created, so `reverse` can no
    // longer consume them. A write-off is therefore a new entry, always.
    let outcome = ledger.reverse(&accruals[0].transfer_id).await;
    assert!(
        matches!(outcome, Err(LedgerError::DoubleSpend(_))),
        "expected the reversal to find a spent posting, got {outcome:?}"
    );
    assert_eq!(
        eur.amount("60.00").unwrap(),
        ledger.balance((LOAN_7, INTEREST), &eur).await.unwrap(),
        "and the accrued interest is untouched by the attempt",
    );
}

#[tokio::test]
async fn the_lender_stays_backed_and_the_walk_stays_clean() {
    let Lender { ledger, eur } = setup().await;
    ledger
        .transfer(
            INTEREST_INCOME,
            (LOAN_7, INTEREST),
            ("600.00", &eur),
            "accrual",
        )
        .await
        .unwrap();
    ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_7, INTEREST), CASH, ("600.00", &eur))
                .transfer(LOAN_7, CASH, ("9400.00", &eur))
                .reference("instalment-1")
                .build()
                .unwrap(),
        )
        .await
        .unwrap();

    // What the lender holds must equal what funded it, and both sides come
    // from account-scoped reads that the application adds itself (ADR-0020).
    let held = Amount::checked_net_sum(
        Arc::clone(&eur),
        [
            ledger.balance(CASH, &eur).await.unwrap(),
            ledger.balance(LOAN_7, &eur).await.unwrap(),
            ledger.balance((LOAN_7, INTEREST), &eur).await.unwrap(),
            ledger.balance((LOAN_7, UNDRAWN), &eur).await.unwrap(),
        ],
    )
    .unwrap();
    let funded = Amount::checked_net_sum(
        Arc::clone(&eur),
        [
            ledger.balance(FUNDING, &eur).await.unwrap().reversed(),
            ledger
                .balance(INTEREST_INCOME, &eur)
                .await
                .unwrap()
                .reversed(),
            ledger.balance(FACILITY, &eur).await.unwrap().reversed(),
        ],
    )
    .unwrap();
    assert_eq!(held, funded, "the lender is exactly backed");

    let report = ledger.verify().await.unwrap();
    assert!(report.is_clean(), "the audit walk found a fault");
}
