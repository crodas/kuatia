//! A credit card, on the book of the bank that issued it.
//!
//! The `loan` example lends a fixed sum once. A card lends over and over
//! against a limit, so three things happen here that no other example reaches:
//!
//! - a limit that refuses a purchase past it, and no account holds a limit
//!   field for it to read;
//! - a minimum payment, billed into buckets of its own, so a short payment
//!   leaves an exact record of what is still due;
//! - interest on a revolving balance, which a statement paid in full leaves at
//!   nothing.
//!
//! A chargeback closes the set. It is the one operation in the book that
//! `reverse` fits, and `doc/examples/credit-card.md` sets it against the loan
//! write-off, which `reverse` cannot do.
//!
//! Every operation is a method that `main` calls, so the entry shape of a
//! purchase, a statement and a payment each sit in one place.
//!
//! A card is a base id and its buckets are its subaccounts. That is the way
//! round `doc/examples/loan.md` argues, and this program takes it as settled.
//!
//! One flag carries every rule. `DEBIT_MUST_NOT_EXCEED_CREDIT` on each bucket
//! forbids a created debit leg (ADR-0034), so a bucket can only be drawn down
//! by what it holds. On the available-credit bucket that is the limit, and on
//! every claim bucket it is the refusal of an over-application. The boundaries
//! take no flag, because each one mints the mirror of what the book holds.
//!
//! Only a purchase spends capacity. Interest raises what the cardholder owes
//! and touches the limit at nothing, so the bank never refuses its own income.
//! The price is that what is owed can pass the limit, and the closing report
//! names that figure.
//!
//! The rate is 0.1 percent a day, which is 36.5 percent on a 365-day year, so
//! a day on 1,900.00 is exactly 1.90 and every figure below is checkable by
//! eye. The ledger computes none of it.
//!
//! Run with:
//! ```sh
//! cargo run -p kuatia --example credit_card
//! ```

use std::sync::Arc;

use kuatia::prelude::*;

// The boundaries. Value enters and leaves through these, and none takes a flag.
const FUNDING: i64 = 1000;
const INTEREST_INCOME: i64 = 1001;
const LIMIT: i64 = 1002;

// What the bank holds. Floored, so it cannot pay a merchant with money it does
// not have.
const CASH: i64 = 2000;

// Two cards. Each one is a base id, and its buckets are its subaccounts.
const CARD_7: i64 = 7;
const CARD_8: i64 = 8;

// The buckets of a card. The revolving balance sits on the main account,
// because every card has one and a main account costs no extra record.
const BALANCE: i64 = 0;
const INTEREST: i64 = 1;
const PRINCIPAL_DUE: i64 = 2;
const INTEREST_DUE: i64 = 3;
const AVAILABLE: i64 = 4;

// Both rates are weights, because a rate is a split and `allocate` owns the
// remainder rule that a split needs (ADR-0033). One part in a thousand is 0.1
// percent a day, and one part in twenty is the 5 percent a statement bills.
const DAILY_RATE: [u64; 2] = [1, 999];
const MINIMUM_RATE: [u64; 2] = [1, 19];
const MINIMUM_FLOOR: &str = "25.00";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let usd = ledger.asset("USD", "$", 2).await?;

    for id in [FUNDING, INTEREST_INCOME, LIMIT] {
        ledger.create_account(Account::new(id)).await?;
    }
    ledger
        .create_account(Account::debit_must_not_exceed_credit(CASH))
        .await?;
    ledger
        .transfer(FUNDING, CASH, ("20000.00", &usd), "capital-seed")
        .await?;
    println!("Capital in: cash {}", ledger.balance(CASH, &usd).await?);

    // -- Card 7, which pays its statement in full ------------------------------

    // The limit is capacity credited once into an account that forbids
    // overdraft. There is no limit field anywhere, so nothing can read one and
    // nothing can disagree with it.
    issue_card(&ledger, &usd, CARD_7, "3000.00").await?;

    purchase(&ledger, &usd, CARD_7, "400.00", "card-7-purchase-a").await?;
    let disputed = purchase(&ledger, &usd, CARD_7, "150.00", "card-7-purchase-b").await?;
    statement(&ledger, &usd, CARD_7, "Card 7, two purchases").await?;

    // The cardholder says the second purchase was never theirs. The reversal
    // mirrors both movements of the original, so the claim falls and the
    // capacity comes back in one call and under no second rule.
    dispute(&ledger, &disputed.transfer_id).await?;
    statement(&ledger, &usd, CARD_7, "Card 7, after the chargeback").await?;
    check_capacity(&ledger, &usd, CARD_7, "3000.00").await?;
    check_book(&ledger, &usd, "after the chargeback").await?;

    // 5 percent of 400.00 is 20.00, which is under the floor, so the floor is
    // what the statement bills.
    let minimum = close_statement(&ledger, &usd, CARD_7, "2026-01").await?;
    println!("\nCard 7, statement 2026-01: minimum {minimum}");
    statement(&ledger, &usd, CARD_7, "Card 7, billed").await?;

    // Paid in full. The waterfall drains every claim bucket, and the part that
    // retires principal is the part that hands capacity back.
    pay(&ledger, &usd, CARD_7, "400.00", "card-7-payment-1").await?;
    statement(&ledger, &usd, CARD_7, "Card 7, paid in full").await?;
    check_capacity(&ledger, &usd, CARD_7, "3000.00").await?;

    // The grace period needs no date rule here: a card that owes nothing has
    // nothing to charge, so the accrual posts no entry at all.
    let charged = accrue_interest(&ledger, &usd, CARD_7, ValueDate::new(2026, 2, 1)?).await?;
    println!("  the next accrual charged: {}", charged.is_some());

    // -- Card 8, which revolves ------------------------------------------------

    issue_card(&ledger, &usd, CARD_8, "5000.00").await?;
    purchase(&ledger, &usd, CARD_8, "2000.00", "card-8-purchase-a").await?;

    let minimum = close_statement(&ledger, &usd, CARD_8, "2026-01").await?;
    println!("\nCard 8, statement 2026-01: minimum {minimum}");
    pay(&ledger, &usd, CARD_8, "100.00", "card-8-payment-1").await?;
    statement(&ledger, &usd, CARD_8, "Card 8, minimum paid").await?;
    check_capacity(&ledger, &usd, CARD_8, "5000.00").await?;

    // -- A month of interest on what revolved ----------------------------------

    // One accrual a day, each valued on its own day. The value date is inside
    // the content address, so two identical accruals on two days are two
    // transfers and neither needs a reference to tell it from the other
    // (ADR-0016). The base is the revolving balance alone, so interest does not
    // compound inside a cycle.
    for day in 1..=28 {
        accrue_interest(&ledger, &usd, CARD_8, ValueDate::new(2026, 2, day)?).await?;
    }
    statement(&ledger, &usd, CARD_8, "Card 8, a month of interest").await?;

    // The income boundary now holds thirty debit legs that nothing will ever
    // consume, which is the growth ADR-0021 exists for.
    let folded = ledger.compact(INTEREST_INCOME, &usd).await?;
    println!("  the income boundary folded: {}", folded.is_some());

    // -- The limit, and the two figures that are not the same one --------------

    // Interest spent no capacity, so what the cardholder owes and what the card
    // can still buy no longer add to the limit. Both figures are right. The
    // limit bounds a purchase, and it was never a bound on the debt.
    let owed = owed_total(&ledger, &usd, CARD_8).await?;
    let available = ledger.balance((CARD_8, AVAILABLE), &usd).await?;
    println!(
        "\nCard 8: owed {}, available {}, and their sum passes the 5000.00 limit by the interest",
        owed, available,
    );

    // A purchase past the available credit is refused by the floor on that
    // bucket. The refusal is the whole entry, so no claim lands either.
    let cash_before = ledger.balance(CASH, &usd).await?;
    let attempt = purchase(&ledger, &usd, CARD_8, "3200.00", "card-8-purchase-over").await;
    match attempt {
        Err(LedgerError::Selection(e)) => println!("  a purchase over the limit: refused, {e}"),
        other => panic!("expected a selection failure, got {other:?}"),
    }
    assert_eq!(
        cash_before.minor_units(),
        ledger.balance(CASH, &usd).await?.minor_units(),
        "a refused purchase must pay no merchant",
    );

    // The same purchase for what is there goes through to the last cent.
    purchase(&ledger, &usd, CARD_8, "3100.00", "card-8-purchase-b").await?;
    println!(
        "  a purchase for the rest of it: available {}",
        ledger.balance((CARD_8, AVAILABLE), &usd).await?
    );
    check_capacity(&ledger, &usd, CARD_8, "5000.00").await?;

    // -- A statement, and a payment short of it --------------------------------

    let minimum = close_statement(&ledger, &usd, CARD_8, "2026-02").await?;
    println!("\nCard 8, statement 2026-02: minimum {minimum}");
    statement(&ledger, &usd, CARD_8, "Card 8, billed").await?;

    // The ledger refuses a short payment at nothing, and what it gives instead
    // is the exact record of the shortfall. Collections reads the due buckets,
    // and no application state holds the figure.
    pay(&ledger, &usd, CARD_8, "100.00", "card-8-payment-2").await?;
    let short = minimum.checked_sub(&usd.amount("100.00")?)?;
    println!("  paid 100.00 of {minimum}, so {short} is still due");
    statement(&ledger, &usd, CARD_8, "Card 8, short of the minimum").await?;
    check_capacity(&ledger, &usd, CARD_8, "5000.00").await?;

    pay(&ledger, &usd, CARD_8, "203.20", "card-8-payment-3").await?;
    statement(&ledger, &usd, CARD_8, "Card 8, the statement cleared").await?;
    check_capacity(&ledger, &usd, CARD_8, "5000.00").await?;
    check_book(&ledger, &usd, "after the statement cleared").await?;

    // A payment larger than the whole debt is refused by the same floors that
    // refuse an over-application to one bucket. `pay` enforces no ceiling of
    // its own: it puts the remainder at the revolving balance and lets the
    // bucket answer.
    let attempt = pay(&ledger, &usd, CARD_8, "5000.00", "card-8-payment-over").await;
    match attempt {
        Err(LedgerError::Selection(e)) => println!("  a payment over the debt: refused, {e}"),
        other => panic!("expected a selection failure, got {other:?}"),
    }

    // -- What the bank earned --------------------------------------------------

    // A boundary mints its debits, so its balance is the mirror of what the
    // book holds. `balance_in_normal_side` states each figure on the side a
    // report reads it on, and no boundary carries a flag for it to read.
    println!("\nThe period, from the boundaries:");
    for (label, id) in [
        ("capital in      ", FUNDING),
        ("interest earned ", INTEREST_INCOME),
    ] {
        println!(
            "  {label} {:>12}",
            ledger.balance_in_normal_side(id, &usd).await?.to_string()
        );
    }

    // A turnover is a gross flow and never a business category. The revolving
    // balance of card 8 credits every purchase and debits every cent that left
    // the bucket, so a payment and a statement slice read the same there.
    let revolving = ledger.turnover((CARD_8, BALANCE), &usd).await?;
    println!(
        "  card 8, ever charged  {:>12}",
        revolving.credit.to_string()
    );
    println!(
        "  card 8, ever cleared  {:>12}",
        revolving.debit.to_string()
    );

    // -- The closing report ----------------------------------------------------

    // The two sides of the book, each added from account-scoped reads. They
    // agree because every envelope conserved, and `check_book` has asserted the
    // same thing over every account at once at each step above.
    let cash = ledger.balance(CASH, &usd).await?;
    let card_7 = owed_total(&ledger, &usd, CARD_7).await?;
    let card_8 = owed_total(&ledger, &usd, CARD_8).await?;
    let held = Amount::checked_net_sum(
        Arc::clone(&usd),
        [cash.clone(), card_7.clone(), card_8.clone()],
    )?;

    println!("\nWhat the bank holds:");
    println!("  cash            {:>12}", cash.to_string());
    println!("  card 7, owed    {:>12}", card_7.to_string());
    println!("  card 8, owed    {:>12}", card_8.to_string());
    println!("  net             {:>12}", held.to_string());

    let funded = Amount::checked_net_sum(
        Arc::clone(&usd),
        [
            ledger.balance_in_normal_side(FUNDING, &usd).await?,
            ledger.balance_in_normal_side(INTEREST_INCOME, &usd).await?,
        ],
    )?;
    println!("  funded by       {:>12}", funded.to_string());
    // An amount compares as a field compare over the asset, the magnitude and
    // the direction, so this one line checks that both sides name the same
    // asset and stand on the same side.
    assert_eq!(
        held, funded,
        "what the bank holds must equal what funded it"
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

/// Open the buckets of one card and make its limit real.
///
/// The limit is capacity, credited once into a bucket that forbids overdraft.
/// A purchase spends that capacity, so nothing reads a number and compares it.
async fn issue_card(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
    limit: &str,
) -> Result<(), LedgerError> {
    for sub in [BALANCE, INTEREST, PRINCIPAL_DUE, INTEREST_DUE, AVAILABLE] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit((card, sub)))
            .await?;
    }
    ledger
        .transfer(
            LIMIT,
            (card, AVAILABLE),
            (limit, usd),
            format!("card-{card}-limit"),
        )
        .await?;
    Ok(())
}

/// One purchase: the bank pays the merchant and holds a claim instead.
///
/// The second movement is what makes the limit a rule. It spends the capacity
/// in the same transaction that creates the claim, so no interleaving can take
/// a card past its limit and no code reads a balance to decide.
async fn purchase(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
    amount: &str,
    reference: &str,
) -> Result<Receipt, LedgerError> {
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(CASH, (card, BALANCE), (amount, usd))
                .transfer((card, AVAILABLE), LIMIT, (amount, usd))
                .reference(reference)
                .build()?,
        )
        .await
}

/// Undo a purchase the cardholder disputes.
///
/// A reversal is right here and wrong for a loan write-off. It consumes the
/// postings the original created, so it works only while they are all still
/// live, and it keeps the value date of the original, which is what a
/// chargeback wants and a write-off does not.
async fn dispute(ledger: &Ledger, transfer: &TransferId) -> Result<Receipt, LedgerError> {
    ledger.reverse(transfer).await
}

/// One day of interest on what the card revolves.
///
/// The base is the revolving balance alone, so interest does not compound
/// inside a cycle. A card that owes nothing is charged nothing, and the entry
/// is skipped rather than committed at zero, because a zero movement is not a
/// movement.
async fn accrue_interest(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
    date: ValueDate,
) -> Result<Option<Amount>, Box<dyn std::error::Error>> {
    let base = ledger.balance((card, BALANCE), usd).await?;
    let mut parts = allocate(&base, &DAILY_RATE)?;
    let day = parts.swap_remove(0);
    if day.is_zero() {
        return Ok(None);
    }
    ledger
        .commit(
            TransferBuilder::new()
                .transfer(INTEREST_INCOME, (card, INTEREST), day.clone())
                .value_date(date)
                .reference(format!("card-{card}-accrual-{date}"))
                .build()?,
        )
        .await?;
    Ok(Some(day))
}

/// What the next statement will bill, in its two parts.
///
/// The parts stay apart because the capacity identity is read off the accounts.
/// A single due bucket would hide the principal inside it, and then nothing
/// could say what the limit still covers.
async fn minimum_parts(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
) -> Result<(Amount, Amount), Box<dyn std::error::Error>> {
    let balance = ledger.balance((card, BALANCE), usd).await?;
    let interest = ledger.balance((card, INTEREST), usd).await?;
    let floor = usd.amount(MINIMUM_FLOOR)?;
    let mut parts = allocate(&balance, &MINIMUM_RATE)?;
    let share = parts.swap_remove(0);

    let principal = if balance.minor_units() <= floor.minor_units() {
        balance
    } else if share.minor_units() < floor.minor_units() {
        floor
    } else {
        share
    };
    Ok((principal, interest))
}

/// The figure a cardholder must pay, and no entry.
///
/// It is a percentage of the revolving balance, a floor under that, and every
/// cent of interest the cycle accrued. The ledger holds no rate and no floor,
/// so this rule lives here and a different issuer writes a different one.
async fn minimum_payment(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
) -> Result<Amount, Box<dyn std::error::Error>> {
    let (principal, interest) = minimum_parts(ledger, usd, card).await?;
    Ok(principal.checked_add(&interest)?)
}

/// Close a cycle and bill the minimum into the due buckets.
///
/// Nothing enters or leaves the book, and the total the cardholder owes does
/// not move. What changes is that part of it now has a due date, and the floor
/// on each due bucket is what refuses paying more into it than was billed.
async fn close_statement(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
    cycle: &str,
) -> Result<Amount, Box<dyn std::error::Error>> {
    let (principal, interest) = minimum_parts(ledger, usd, card).await?;
    let minimum = principal.checked_add(&interest)?;
    if minimum.is_zero() {
        return Ok(minimum);
    }

    let mut builder = TransferBuilder::new();
    if !principal.is_zero() {
        builder = builder.transfer((card, BALANCE), (card, PRINCIPAL_DUE), principal);
    }
    if !interest.is_zero() {
        builder = builder.transfer((card, INTEREST), (card, INTEREST_DUE), interest);
    }
    ledger
        .commit(
            builder
                .reference(format!("card-{card}-statement-{cycle}"))
                .build()?,
        )
        .await?;
    Ok(minimum)
}

/// One payment, applied down the waterfall in a single entry.
///
/// The order is the application's, and the floors enforce none of it. What the
/// ledger does enforce is the last movement: capacity comes back for the part
/// that retired principal and not for the part that paid interest, because
/// interest never spent any. A remainder past the whole debt is left at the
/// revolving balance for its floor to refuse, so this method needs no ceiling
/// of its own.
async fn pay(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
    amount: &str,
    reference: &str,
) -> Result<Receipt, LedgerError> {
    let mut left = usd.amount(amount)?;
    let mut principal = Amount::zero(Arc::clone(usd));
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
        let owed = ledger.balance((card, sub), usd).await?;
        if owed.is_zero() {
            continue;
        }
        let part = if owed.minor_units() <= left.minor_units() {
            owed
        } else {
            left.clone()
        };
        left = left.checked_sub(&part)?;
        if retires_principal {
            principal = principal.checked_add(&part)?;
        }
        builder = builder.transfer((card, sub), CASH, part);
    }

    if !left.is_zero() {
        builder = builder.transfer((card, BALANCE), CASH, left);
    }
    if !principal.is_zero() {
        builder = builder.transfer(LIMIT, (card, AVAILABLE), principal);
    }
    ledger.commit(builder.reference(reference).build()?).await
}

/// What one card owes the bank, across every claim bucket.
///
/// The available credit is not a claim, so it is not here. It is the only
/// bucket of the five that answers what the card can still do rather than what
/// it has already done.
async fn owed_total(ledger: &Ledger, usd: &Arc<Asset>, card: i64) -> Result<Amount, LedgerError> {
    let mut parts = Vec::new();
    for sub in [BALANCE, INTEREST, PRINCIPAL_DUE, INTEREST_DUE] {
        parts.push(ledger.balance((card, sub), usd).await?);
    }
    Amount::checked_net_sum(Arc::clone(usd), parts).map_err(Into::into)
}

/// The statement of one card, bucket by bucket.
///
/// `balances` answers the whole statement in one account-bounded read, and this
/// names the buckets instead so the table stays in a fixed order.
async fn statement(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("\n{label}:");
    for (name, sub) in [
        ("revolving    ", BALANCE),
        ("interest     ", INTEREST),
        ("principal due", PRINCIPAL_DUE),
        ("interest due ", INTEREST_DUE),
        ("available    ", AVAILABLE),
    ] {
        println!(
            "  {name} {:>12}",
            ledger.balance((card, sub), usd).await?.to_string()
        );
    }
    println!(
        "  owed          {:>12}",
        owed_total(ledger, usd, card).await?.to_string()
    );
    println!(
        "  next minimum  {:>12}",
        minimum_payment(ledger, usd, card).await?.to_string()
    );
    Ok(())
}

/// The whole of "no over the limit", in one identity.
///
/// Capacity leaves on a purchase and comes back on the part of a payment that
/// retires principal, so the three buckets a purchase can touch always add to
/// the limit. A break here means an entry forgot its capacity movement, and no
/// balance read enforces the limit instead.
async fn check_capacity(
    ledger: &Ledger,
    usd: &Arc<Asset>,
    card: i64,
    limit: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut parts = Vec::new();
    for sub in [AVAILABLE, BALANCE, PRINCIPAL_DUE] {
        parts.push(ledger.balance((card, sub), usd).await?);
    }
    let covered = Amount::checked_net_sum(Arc::clone(usd), parts)?;
    assert_eq!(
        covered,
        usd.amount(limit)?,
        "card {card} no longer covers its limit",
    );
    Ok(())
}

/// Every account the program owns, in one list.
///
/// The ledger folds value across no accounts, so an application that wants a
/// book-wide figure adds the per-account reads itself (ADR-0020).
fn book_accounts() -> Vec<AccountId> {
    let mut all = vec![
        AccountId::new(FUNDING),
        AccountId::new(INTEREST_INCOME),
        AccountId::new(LIMIT),
        AccountId::new(CASH),
    ];
    for card in [CARD_7, CARD_8] {
        for sub in [BALANCE, INTEREST, PRINCIPAL_DUE, INTEREST_DUE, AVAILABLE] {
            all.push(AccountId::with_sub(card, sub));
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
    usd: &Arc<Asset>,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut total = Amount::zero(Arc::clone(usd));
    for account in book_accounts() {
        total = total.checked_net(&ledger.balance(account, usd).await?)?;
    }
    assert!(total.is_zero(), "the book did not balance {label}: {total}");
    Ok(())
}
