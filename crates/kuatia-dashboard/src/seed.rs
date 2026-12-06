//! Demo data. Builds an in-memory ledger with a handful of accounts, and funds
//! them from an external boundary account. It then runs payments and a
//! multi-asset trade, so the dashboard has something to show.

use std::error::Error;
use std::sync::Arc;

use kuatia::ledger::Ledger;
use kuatia_core::{Account, AccountId, Asset, TransferBuilder};

/// Well-known account ids used by the demo.
pub const TREASURY: AccountId = AccountId::new(1);
pub const EXTERNAL: AccountId = AccountId::new(99);
pub const ALICE: AccountId = AccountId::new(100);
/// A subaccount of Alice: an earmarked savings bucket under the same base id,
/// with its own balance that is never summed into Alice's main account.
pub const ALICE_SAVINGS: AccountId = AccountId::with_sub(100, 1);
pub const BOB: AccountId = AccountId::new(101);
pub const CAROL: AccountId = AccountId::new(102);
pub const MERCHANT: AccountId = AccountId::new(103);

/// Human-readable labels for the seeded accounts, surfaced by the API so the
/// frontend can show names instead of raw ids. Labels are per base account; a
/// subaccount (an inflight hold) shares its base account's label.
pub fn account_label(id: AccountId) -> Option<&'static str> {
    Some(match id.base() {
        TREASURY => "Treasury",
        EXTERNAL => "External",
        ALICE => "Alice",
        ALICE_SAVINGS => "Alice / Savings",
        BOB => "Bob",
        CAROL => "Carol",
        MERCHANT => "Merchant",
        _ => return None,
    })
}

/// Connect to the ledger database at `db_url` and create the schema. The URL
/// scheme selects the backend (e.g. `sqlite::memory:`, `sqlite://kuatia.db`,
/// `postgres://user:pass@host/db`).
pub async fn connect(db_url: &str) -> Result<Arc<Ledger>, Box<dyn Error>> {
    Ok(Arc::new(Ledger::connect(db_url).await?))
}

/// Seed the demo data only if the ledger has no accounts yet. Returns `true` if
/// it seeded, and `false` if the ledger was already populated. So a second run
/// with `--seed` against a persistent database is a safe no-op, and not a
/// duplicate-id error.
pub async fn seed_if_empty(ledger: &Arc<Ledger>) -> Result<bool, Box<dyn Error>> {
    if !ledger.list_accounts().await?.is_empty() {
        return Ok(false);
    }
    populate(ledger).await?;
    Ok(true)
}

/// Populate the ledger with demo accounts and a spread of transfers.
pub async fn populate(ledger: &Arc<Ledger>) -> Result<(), Box<dyn Error>> {
    // Register the assets first: an amount cannot be built without its asset,
    // so nothing below could be expressed otherwise. Naming each by code both
    // registers it and hands back the handle.
    let usd = ledger.asset("USD", "$", 2).await?;
    let eur = ledger.asset("EUR", "\u{20ac}", 2).await?;
    let btc = ledger.asset("BTC", "\u{20bf}", 8).await?;

    // Treasury and the external boundary permit overdraft (they hold the
    // negative side of issuance/deposits); the user accounts forbid it.
    create(ledger, TREASURY, false).await?;
    create(ledger, EXTERNAL, false).await?;
    create(ledger, ALICE, true).await?;
    create(ledger, ALICE_SAVINGS, true).await?;
    create(ledger, BOB, true).await?;
    // Carol may overdraw (no floor under the single-flag model).
    create(ledger, CAROL, false).await?;
    create(ledger, MERCHANT, true).await?;

    // Fund accounts from the external boundary. Each string is parsed at its
    // asset's own scale, so the 8-decimal BTC amount needs no special case.
    // Each carries a distinct reference, which is what a deposit needs to be
    // its own transfer: one consumes nothing, so two of the same amount to the
    // same account would otherwise be byte-identical and the second a replay.
    deposit(ledger, ALICE, ("1000.00", &usd), "funding:alice-usd").await?;
    deposit(ledger, BOB, ("500.00", &eur), "funding:bob-eur").await?;
    deposit(ledger, ALICE, ("0.50000000", &btc), "funding:alice-btc").await?;
    deposit(ledger, CAROL, ("200.00", &usd), "funding:carol-usd").await?;

    // Ordinary payments between held balances.
    pay(
        ledger,
        ALICE,
        BOB,
        ("150.00", &usd),
        "payment:alice-bob-usd",
    )
    .await?;
    pay(
        ledger,
        BOB,
        MERCHANT,
        ("80.00", &eur),
        "payment:bob-merchant-eur",
    )
    .await?;
    pay(
        ledger,
        ALICE,
        MERCHANT,
        ("0.10000000", &btc),
        "payment:alice-merchant-btc",
    )
    .await?;

    // Carol spends past her balance, into overdraft.
    pay(
        ledger,
        CAROL,
        MERCHANT,
        ("250.00", &usd),
        "payment:carol-merchant-usd",
    )
    .await?;

    // Alice earmarks part of her balance into her savings subaccount. The two
    // balances stay segregated under the same base id.
    pay(
        ledger,
        ALICE,
        ALICE_SAVINGS,
        ("300.00", &usd),
        "earmark:alice-savings",
    )
    .await?;

    // Atomic multi-asset trade: Alice buys EUR from Bob with USD.
    let trade = TransferBuilder::new()
        .pay(ALICE, BOB, ("100.00", &usd))
        .pay(BOB, ALICE, ("90.00", &eur))
        .reference("trade:alice-bob-usd-eur")
        .build()?;
    ledger.commit(trade).await?;

    Ok(())
}

async fn create(
    ledger: &Arc<Ledger>,
    id: AccountId,
    debit_must_not_exceed_credit: bool,
) -> Result<(), Box<dyn Error>> {
    let account = if debit_must_not_exceed_credit {
        Account::debit_must_not_exceed_credit(id)
    } else {
        Account::new(id)
    };
    ledger.create_account(account).await?;
    Ok(())
}

async fn deposit(
    ledger: &Arc<Ledger>,
    to: AccountId,
    amount: (&str, &Arc<Asset>),
    reference: &str,
) -> Result<(), Box<dyn Error>> {
    let transfer = TransferBuilder::new()
        .deposit(to, amount, EXTERNAL)
        .reference(reference)
        .build()?;
    ledger.commit(transfer).await?;
    Ok(())
}

async fn pay(
    ledger: &Arc<Ledger>,
    from: AccountId,
    to: AccountId,
    amount: (&str, &Arc<Asset>),
    reference: &str,
) -> Result<(), Box<dyn Error>> {
    let transfer = TransferBuilder::new()
        .pay(from, to, amount)
        .reference(reference)
        .build()?;
    ledger.commit(transfer).await?;
    Ok(())
}
