//! A term loan, on the book of the lender that wrote it.
//!
//! The `credit_line` example borrows a facility. This one lends. A lender pays
//! cash out, holds a claim instead, earns interest on it day by day, takes the
//! cash back in instalments, and now and then does not. So four things happen
//! here that no other example reaches:
//!
//! - a disbursement, which converts cash into a claim and crosses no boundary;
//! - an accrual, which is the one entry that creates value on a schedule;
//! - an instalment, which is several claims retired in one transaction;
//! - a loss, which is a claim that leaves the book instead of converting.
//!
//! A loan is a base id and its buckets are subaccounts of it. That is the way
//! round it has to be. An inflight hold replaces the subaccount of its
//! destination rather than nesting under it, so a loan parked under a
//! per-bucket account would share a subaccount space with every hold against
//! that account. It also inverts the cheap read: `balances` on a per-bucket
//! account is one row per loan, which is the unbounded read ADR-0020 exists to
//! prevent, and `balances` on the loan is one row per bucket.
//!
//! Two flags carry the rules, and each one names a leg the account may not
//! create (ADR-0034):
//!
//! - `DEBIT_MUST_NOT_EXCEED_CREDIT` on cash and on every receivable bucket. The
//!   lender cannot lend money it does not hold, and a borrower cannot repay
//!   more than a bucket owes.
//! - `CREDIT_MUST_NOT_EXCEED_DEBIT` on the suspense and on the allowance. A
//!   receipt cannot pay out more than arrived, and a provision cannot be
//!   released past what was raised.
//!
//! No boundary takes a normal-side flag. A boundary mints debit legs, so its
//! balance is a debit, and `balance_in_normal_side` reports an unflagged
//! account as the credit a report wants (ADR-0025).
//!
//! The rate is 7.3 percent on a 365-day year, so the daily accrual on 100,000
//! is exactly 20.00 and every figure below is checkable by eye. The ledger
//! computes none of it.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example loan
//! ```

use std::sync::Arc;

use kuatia::prelude::*;

// The boundaries. Value enters and leaves through these, so each carries the
// mirror of what the book holds and none of them takes a flag.
const FUNDING: i64 = 1000;
const INTEREST_INCOME: i64 = 1001;
const PROVISION_EXPENSE: i64 = 1002;
const LOSS: i64 = 1003;
const FACILITY: i64 = 1004;

// What the lender holds. Floored, so it cannot pay out what it does not have.
const CASH: i64 = 2000;

// Money that arrived before anyone knew which bucket it settles. One
// subaccount per receipt, and the ceiling is what makes it self-reconciling.
const SUSPENSE: i64 = 2100;

// Two loans. Each one is a base id, and its buckets are its subaccounts.
const LOAN_7: i64 = 7;
const LOAN_8: i64 = 8;

// The buckets of a loan. The principal sits on the main account, because every
// loan has one and a main account costs no extra record.
const PRINCIPAL: i64 = 0;
const INTEREST: i64 = 1;
const PAST_DUE: i64 = 2;
const ALLOWANCE: i64 = 3;
const UNDRAWN: i64 = 4;

// The receipt that arrives before its allocation is known.
const RECEIPT: i64 = 99;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let eur = ledger.asset("EUR", "\u{20ac}", 2).await?;

    for id in [FUNDING, INTEREST_INCOME, PROVISION_EXPENSE, LOSS, FACILITY] {
        ledger.create_account(Account::new(id)).await?;
    }
    ledger
        .create_account(Account::debit_must_not_exceed_credit(CASH))
        .await?;
    ledger
        .create_account(Account::credit_must_not_exceed_debit((SUSPENSE, RECEIPT)))
        .await?;

    // -- Capital ---------------------------------------------------------------

    // A lender needs money before it has claims. The floor on cash is what
    // turns that sentence into a rule nothing can bypass.
    ledger
        .transfer(FUNDING, CASH, ("500000.00", &eur), "capital-seed")
        .await?;
    println!("Capital in: cash {}", ledger.balance(CASH, &eur).await?);

    // -- A committed facility, and the first draw ------------------------------

    // Loan 7 is committed at 120,000 and drawn in two parts. A commitment is
    // the credit-line capacity pattern: there is no numeric limit field, so the
    // limit is capacity credited once into an account that forbids overdraft.
    open_loan(&ledger, LOAN_7).await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit((LOAN_7, UNDRAWN)))
        .await?;
    ledger
        .transfer(
            FACILITY,
            (LOAN_7, UNDRAWN),
            ("120000.00", &eur),
            "loan-7-commitment",
        )
        .await?;

    // The draw. Cash becomes a claim on the borrower, which is one movement in
    // one asset inside the custody tree, and it needs no boundary. The second
    // movement spends the capacity, so the commitment cannot be drawn twice.
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(CASH, LOAN_7, ("100000.00", &eur))
                .transfer((LOAN_7, UNDRAWN), FACILITY, ("100000.00", &eur))
                .reference("loan-7-draw-1")
                .build()?,
        )
        .await?;
    report_loan(&ledger, &eur, LOAN_7, "Loan 7, drawn").await?;
    check_book(&ledger, &eur, "after the first draw").await?;

    // -- A month of interest ---------------------------------------------------

    // One accrual a day, each valued on its own day. The value date is inside
    // the content address, so two identical accruals on two days are two
    // transfers and neither needs a reference to tell it from the other
    // (ADR-0016).
    for day in 1..=30 {
        ledger
            .commit(
                TransferBuilder::new()
                    .transfer(INTEREST_INCOME, (LOAN_7, INTEREST), ("20.00", &eur))
                    .value_date(ValueDate::new(2026, 1, day)?)
                    .reference(format!("loan-7-accrual-2026-01-{day:02}"))
                    .build()?,
            )
            .await?;
    }
    println!(
        "\nA month of interest: accrued {}",
        ledger.balance((LOAN_7, INTEREST), &eur).await?
    );

    // The income boundary now holds thirty debit legs that nothing will ever
    // consume, which is the growth ADR-0021 exists for. A bucket needs no
    // compaction: the next instalment spends its legs.
    let folded = ledger.compact(INTEREST_INCOME, &eur).await?;
    println!("  the income boundary folded: {}", folded.is_some());

    // -- An instalment ---------------------------------------------------------

    // Interest first, then principal. The order is the application's: the floors
    // refuse an overpayment and enforce no sequence, and `allocate` divides by
    // weight rather than filling a waterfall.
    ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_7, INTEREST), CASH, ("600.00", &eur))
                .transfer(LOAN_7, CASH, ("9400.00", &eur))
                .reference("loan-7-instalment-1")
                .build()?,
        )
        .await?;
    report_loan(&ledger, &eur, LOAN_7, "Loan 7, after instalment 1").await?;
    check_book(&ledger, &eur, "after instalment 1").await?;

    // -- An instalment that claims more interest than accrued ------------------

    // The interest bucket is empty, so the first movement cannot be covered.
    // The refusal is the whole entry: no principal moves and no cash lands.
    let cash_before = ledger.balance(CASH, &eur).await?;
    let attempt = ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_7, INTEREST), CASH, ("100.00", &eur))
                .transfer(LOAN_7, CASH, ("9900.00", &eur))
                .reference("loan-7-instalment-mis-allocated")
                .build()?,
        )
        .await;
    match attempt {
        Err(LedgerError::Selection(e)) => println!("\nA mis-allocated instalment: refused, {e}"),
        other => panic!("expected a selection failure, got {other:?}"),
    }
    assert_eq!(
        cash_before.minor_units(),
        ledger.balance(CASH, &eur).await?.minor_units(),
        "a refused entry must land no cash",
    );

    // -- A receipt that arrives before its allocation --------------------------

    // The money is real the moment it lands, so cash rises now. The suspense
    // forbids a credit leg, so it pays by minting the debit it is allowed to
    // create, and that debit is the record of what arrived.
    ledger
        .transfer(
            (SUSPENSE, RECEIPT),
            CASH,
            ("10500.00", &eur),
            "receipt-99-arrived",
        )
        .await?;
    println!(
        "\nReceipt 99 arrived: cash {}, unapplied {}",
        ledger.balance(CASH, &eur).await?,
        ledger
            .balance_in_normal_side((SUSPENSE, RECEIPT), &eur)
            .await?
    );

    // A second month, posted as one entry. The shape does not care whether a
    // period is one accrual or thirty.
    ledger
        .transfer(
            INTEREST_INCOME,
            (LOAN_7, INTEREST),
            ("543.60", &eur),
            "loan-7-accrual-2026-02",
        )
        .await?;

    // Applying the receipt retires the claims against the arrival. Cash is not
    // touched a second time, because the arrival already raised it, and the
    // suspense covers the entry by consuming the debit leg it issued.
    ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_7, INTEREST), (SUSPENSE, RECEIPT), ("543.60", &eur))
                .transfer(LOAN_7, (SUSPENSE, RECEIPT), ("9456.40", &eur))
                .reference("receipt-99-applied")
                .build()?,
        )
        .await?;
    println!(
        "Receipt 99 applied: cash {}, still unapplied {}",
        ledger.balance(CASH, &eur).await?,
        ledger
            .balance_in_normal_side((SUSPENSE, RECEIPT), &eur)
            .await?
    );
    report_loan(&ledger, &eur, LOAN_7, "Loan 7, after the receipt").await?;
    check_book(&ledger, &eur, "after the receipt").await?;

    // The 500.00 left over is the overpayment, and it needed no account of its
    // own. An application larger than the arrival is refused by the ceiling.
    let attempt = ledger
        .transfer(
            LOAN_7,
            (SUSPENSE, RECEIPT),
            ("600.00", &eur),
            "receipt-99-over-applied",
        )
        .await;
    match attempt {
        Err(LedgerError::Selection(e)) => println!("  an over-application: refused, {e}"),
        other => panic!("expected a selection failure, got {other:?}"),
    }

    // The remainder settles against the principal, which drains the receipt. A
    // drained subaccount holds no live posting, so `close` proves the receipt is
    // finished rather than marks it as finished.
    ledger
        .transfer(
            LOAN_7,
            (SUSPENSE, RECEIPT),
            ("500.00", &eur),
            "receipt-99-remainder",
        )
        .await?;
    assert!(
        !ledger.has_live_postings((SUSPENSE, RECEIPT)).await?,
        "the receipt is drained",
    );
    ledger.close((SUSPENSE, RECEIPT)).await?;
    println!("  the remainder settled, and receipt 99 is closed");

    // -- The second draw, and one past the commitment --------------------------

    ledger
        .commit(
            TransferBuilder::new()
                .transfer(CASH, LOAN_7, ("20000.00", &eur))
                .transfer((LOAN_7, UNDRAWN), FACILITY, ("20000.00", &eur))
                .reference("loan-7-draw-2")
                .build()?,
        )
        .await?;
    println!(
        "\nLoan 7, drawn again: undrawn {}",
        ledger.balance((LOAN_7, UNDRAWN), &eur).await?
    );

    let attempt = ledger
        .commit(
            TransferBuilder::new()
                .transfer(CASH, LOAN_7, ("5000.00", &eur))
                .transfer((LOAN_7, UNDRAWN), FACILITY, ("5000.00", &eur))
                .reference("loan-7-draw-3")
                .build()?,
        )
        .await;
    match attempt {
        Err(LedgerError::Selection(e)) => println!("  a draw past the commitment: refused, {e}"),
        other => panic!("expected a selection failure, got {other:?}"),
    }

    // -- A second loan, which the first one cannot see -------------------------

    // No commitment on this one, so there is no undrawn bucket. The account the
    // pair would need is redundant on a loan that draws once.
    open_loan(&ledger, LOAN_8).await?;
    ledger
        .transfer(CASH, LOAN_8, ("50000.00", &eur), "loan-8-draw-1")
        .await?;
    ledger
        .transfer(
            INTEREST_INCOME,
            (LOAN_8, INTEREST),
            ("300.00", &eur),
            "loan-8-accrual-2026-02",
        )
        .await?;
    report_loan(&ledger, &eur, LOAN_8, "Loan 8, drawn and accrued").await?;

    // -- Delinquency -----------------------------------------------------------

    // The instalment did not arrive, so the slice that is late moves bucket.
    // Nothing enters or leaves the book, and the total the borrower owes does
    // not move either.
    ledger
        .transfer(
            LOAN_8,
            (LOAN_8, PAST_DUE),
            ("5000.00", &eur),
            "loan-8-aged-30",
        )
        .await?;
    report_loan(&ledger, &eur, LOAN_8, "Loan 8, one instalment late").await?;
    check_book(&ledger, &eur, "after the aging").await?;

    // -- A provision, and the write-off that spends it -------------------------

    // The allowance forbids a credit leg, so it raises a provision by minting
    // the debit it is allowed to create. It holds a debit against a book whose
    // claims are credits, which is what a contra account is here.
    ledger
        .transfer(
            (LOAN_8, ALLOWANCE),
            PROVISION_EXPENSE,
            ("5000.00", &eur),
            "loan-8-provision-1",
        )
        .await?;
    report_loan(&ledger, &eur, LOAN_8, "Loan 8, provisioned").await?;

    // The write-off is a new entry and never a `reverse`. A reversal keeps the
    // value date of the original, so it would undo income in the period that
    // earned it, and `reverse` consumes the postings the original created, which
    // an instalment or a compaction may already have spent.
    //
    // The claim leaves the book, and the provision that was raised against it is
    // released in the same entry. The release consumes the allowance's own debit
    // leg, so releasing more than was provisioned is not an application rule.
    ledger
        .commit(
            TransferBuilder::new()
                .transfer((LOAN_8, PAST_DUE), LOSS, ("5000.00", &eur))
                .transfer(PROVISION_EXPENSE, (LOAN_8, ALLOWANCE), ("5000.00", &eur))
                .reference("loan-8-write-off-1")
                .build()?,
        )
        .await?;
    report_loan(&ledger, &eur, LOAN_8, "Loan 8, written off").await?;
    check_book(&ledger, &eur, "after the write-off").await?;

    let attempt = ledger
        .transfer(
            PROVISION_EXPENSE,
            (LOAN_8, ALLOWANCE),
            ("1.00", &eur),
            "loan-8-release-again",
        )
        .await;
    match attempt {
        Err(LedgerError::Selection(e)) => println!("  a second release: refused, {e}"),
        other => panic!("expected a selection failure, got {other:?}"),
    }

    // -- What the book earned and lost -----------------------------------------

    // A boundary mints its debits, so its balance is the mirror of what the book
    // holds. `balance_in_normal_side` states each figure on the side a report
    // reads it on, and no boundary carries a flag for it to read.
    println!("\nThe period, from the boundaries:");
    for (label, id) in [
        ("capital in            ", FUNDING),
        ("interest earned       ", INTEREST_INCOME),
        ("losses realized       ", LOSS),
    ] {
        println!(
            "  {label} {:>14}",
            ledger.balance_in_normal_side(id, &eur).await?.to_string()
        );
    }

    // A turnover is a gross flow and never a business category, and which side
    // carries which figure follows from the legs the account owns. The income
    // boundary mints debits, so the accruals land on its debit side. The bucket
    // they credit reports them on its credit side, and its debit side counts
    // every euro that left the bucket: a collection and a reclassification and
    // a write-off all read the same there.
    let income = ledger.turnover(INTEREST_INCOME, &eur).await?;
    let bucket = ledger.turnover((LOAN_7, INTEREST), &eur).await?;
    let provisions = ledger.turnover(PROVISION_EXPENSE, &eur).await?;
    println!("  interest ever accrued  {:>14}", income.debit.to_string());
    println!(
        "  provisions raised      {:>14}",
        provisions.debit.to_string()
    );
    println!(
        "  provisions released    {:>14}",
        provisions.credit.to_string()
    );
    println!("  loan 7, ever accrued   {:>14}", bucket.credit.to_string());
    println!("  loan 7, ever retired   {:>14}", bucket.debit.to_string());

    // -- The closing report ----------------------------------------------------

    // The two sides of the book, each added from account-scoped reads. They
    // agree because every envelope conserved, and `check_book` has asserted the
    // same thing at every step above over every account at once.
    let cash = ledger.balance(CASH, &eur).await?;
    let loan_7 = carrying_value(&ledger, &eur, LOAN_7).await?;
    let loan_8 = carrying_value(&ledger, &eur, LOAN_8).await?;
    let unapplied = ledger.balance((SUSPENSE, RECEIPT), &eur).await?;
    let held = Amount::checked_net_sum(
        Arc::clone(&eur),
        [
            cash.clone(),
            loan_7.clone(),
            loan_8.clone(),
            unapplied.clone(),
        ],
    )?;

    println!("\nWhat the lender holds:");
    println!("  cash              {:>14}", cash.to_string());
    println!("  loan 7, carrying  {:>14}", loan_7.to_string());
    println!("  loan 8, carrying  {:>14}", loan_8.to_string());
    println!("  less unapplied    {:>14}", unapplied.to_string());
    println!("  net               {:>14}", held.to_string());

    let funded = Amount::checked_net_sum(
        Arc::clone(&eur),
        [
            ledger.balance_in_normal_side(FUNDING, &eur).await?,
            ledger.balance_in_normal_side(INTEREST_INCOME, &eur).await?,
            ledger.balance_in_normal_side(LOSS, &eur).await?,
        ],
    )?;
    println!("  funded by         {:>14}", funded.to_string());
    // An amount compares as a field compare over the asset, the magnitude and
    // the direction, so this one line checks that both sides name the same
    // asset and stand on the same side.
    assert_eq!(
        held, funded,
        "what the lender holds must equal what funded it"
    );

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

    Ok(())
}

/// Open the buckets of one loan.
///
/// Each bucket is a full account record with its own flags, so a loan costs one
/// record per bucket it can ever use. The principal sits on the main account.
async fn open_loan(ledger: &Ledger, loan: i64) -> Result<(), LedgerError> {
    for sub in [PRINCIPAL, INTEREST, PAST_DUE] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit((loan, sub)))
            .await?;
    }
    ledger
        .create_account(Account::credit_must_not_exceed_debit((loan, ALLOWANCE)))
        .await
}

/// The statement of one loan, bucket by bucket.
///
/// `balances` answers the whole statement in one account-bounded read, and this
/// names the buckets instead so the table stays in a fixed order. A hold
/// against the loan would add a row to that read, which the `INFLIGHT` flag
/// names.
async fn report_loan(
    ledger: &Ledger,
    eur: &Arc<Asset>,
    loan: i64,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("\n{label}:");
    for (name, sub) in [
        ("principal", PRINCIPAL),
        ("interest ", INTEREST),
        ("past due ", PAST_DUE),
        ("allowance", ALLOWANCE),
    ] {
        println!(
            "  {name} {:>14}",
            ledger.balance((loan, sub), eur).await?.to_string()
        );
    }
    println!(
        "  carrying  {:>14}",
        carrying_value(ledger, eur, loan).await?.to_string()
    );
    Ok(())
}

/// What one loan is worth to the lender.
///
/// Every claim bucket is a credit and the allowance is a debit, so the figure
/// is a net across the two sides. `checked_net_sum` is the fold of the one
/// operation that crosses them, and it carries the asset into the answer.
async fn carrying_value(
    ledger: &Ledger,
    eur: &Arc<Asset>,
    loan: i64,
) -> Result<Amount, LedgerError> {
    let mut parts = Vec::new();
    for sub in [PRINCIPAL, INTEREST, PAST_DUE, ALLOWANCE] {
        parts.push(ledger.balance((loan, sub), eur).await?);
    }
    Amount::checked_net_sum(Arc::clone(eur), parts).map_err(Into::into)
}

/// Every account the program owns, in one list.
///
/// The ledger folds value across no accounts, so an application that wants a
/// book-wide figure adds the per-account reads itself (ADR-0020).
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

/// Per-asset conservation, read from every account at once.
///
/// Each committed envelope conserves, so the balances of every account in the
/// book add to nothing. A break here means an entry was wrong, and no rule in
/// the ledger can produce one.
async fn check_book(
    ledger: &Ledger,
    eur: &Arc<Asset>,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut total = Amount::zero(Arc::clone(eur));
    for account in book_accounts() {
        total = total.checked_net(&ledger.balance(account, eur).await?)?;
    }
    assert!(total.is_zero(), "the book did not balance {label}: {total}");
    Ok(())
}
