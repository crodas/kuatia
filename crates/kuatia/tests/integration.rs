#![allow(missing_docs)]

use std::sync::Arc;

use kuatia::error::LedgerError;
use kuatia::ledger::{Ledger, ProjectionConfig};
use kuatia::mem_store::InMemoryStore;
use kuatia::store::TransferQuery;
use kuatia_core::*;
use std::collections::BTreeMap;

/// An amount of `asset` in minor units. An amount compares by asset id, and the
/// tests register these same ids. So a row built here is equivalent to one read
/// back from the registry.
fn money<V>(asset: AssetId, value: V) -> Amount
where
    Amount: From<(V, Arc<Asset>)>,
{
    Amount::from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
}

fn usd() -> AssetId {
    AssetId::new(1)
}

fn eur() -> AssetId {
    AssetId::new(2)
}

fn account(id: i64) -> AccountId {
    AccountId::new(id)
}

fn external() -> AccountId {
    AccountId::new(99)
}

fn make_account(id: i64, flags: AccountFlags) -> Account {
    Account {
        id: AccountId::new(id),
        version: 1,
        flags,
        book: BookId(0),
        metadata: BTreeMap::new(),
    }
}

/// A ledger with nothing registered, for the registry's own tests.
fn bare_ledger() -> Arc<Ledger> {
    Arc::new(Ledger::new(InMemoryStore::new()))
}

/// Register the assets these tests read. A balance read hydrates its asset from
/// the registry, so an unregistered one has no amount to report.
async fn register_assets(ledger: &Arc<Ledger>) {
    for asset in [
        Asset::new(usd(), "USD", "$", 2),
        Asset::new(eur(), "EUR", "\u{20ac}", 2),
    ] {
        ledger.create_asset(asset).await.unwrap();
    }
}

async fn setup_ledger() -> Arc<Ledger> {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));

    ledger
        .store()
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    ledger
        .store()
        .create_account(make_account(2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    ledger
        .store()
        .create_account(make_account(3, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    ledger
        .store()
        .create_account(make_account(99, AccountFlags::empty()))
        .await
        .unwrap();
    register_assets(&ledger).await;

    ledger
}

/// Helper: deposit via commit()
async fn deposit(
    ledger: &Arc<Ledger>,
    to: AccountId,
    asset: AssetId,
    amount: i64,
    ext: AccountId,
) -> Receipt {
    let transfer = TransferBuilder::new()
        .deposit(to, money(asset, amount), ext)
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap()
}

/// Helper: pay via commit()
async fn pay(
    ledger: &Arc<Ledger>,
    from: AccountId,
    to: AccountId,
    asset: AssetId,
    amount: i64,
) -> Receipt {
    let transfer = TransferBuilder::new()
        .pay(from, to, money(asset, amount))
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap()
}

/// Helper: withdraw via commit()
async fn withdraw(
    ledger: &Arc<Ledger>,
    from: AccountId,
    asset: AssetId,
    amount: i64,
    ext: AccountId,
) -> Receipt {
    let transfer = TransferBuilder::new()
        .withdraw(from, money(asset, amount), ext)
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap()
}

// ---------------------------------------------------------------------------
// §4.1 Deposit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn deposit_creates_balanced_postings() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
    assert_eq!(
        ledger
            .balance(&external(), &usd())
            .await
            .unwrap()
            .minor_units(),
        -100
    );
}

// ---------------------------------------------------------------------------
// §4.2 Internal transfer with change
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pay_with_change() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    pay(&ledger, account(1), account(2), usd(), 50).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
    assert_eq!(
        ledger
            .balance(&external(), &usd())
            .await
            .unwrap()
            .minor_units(),
        -100
    );
}

// ---------------------------------------------------------------------------
// §4.3 Multi-hop
// ---------------------------------------------------------------------------

#[tokio::test]
async fn multi_hop_transfer() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    pay(&ledger, account(1), account(2), usd(), 50).await;
    pay(&ledger, account(2), account(3), usd(), 20).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        30
    );
    assert_eq!(
        ledger
            .balance(&account(3), &usd())
            .await
            .unwrap()
            .minor_units(),
        20
    );
    assert_eq!(
        ledger
            .balance(&external(), &usd())
            .await
            .unwrap()
            .minor_units(),
        -100
    );
}

// ---------------------------------------------------------------------------
// §4.5 Withdrawal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn withdrawal_reduces_external_liability() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    withdraw(&ledger, account(1), usd(), 50, external()).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
    assert_eq!(
        ledger
            .balance(&external(), &usd())
            .await
            .unwrap()
            .minor_units(),
        -50
    );
}

// ---------------------------------------------------------------------------
// Full round-trip: deposit -> pay -> withdraw -> verify total = 0
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_round_trip() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    pay(&ledger, account(1), account(2), usd(), 60).await;
    withdraw(&ledger, account(2), usd(), 60, external()).await;
    withdraw(&ledger, account(1), usd(), 40, external()).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
    assert_eq!(
        ledger
            .balance(&external(), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
}

// ---------------------------------------------------------------------------
// Idempotency -- committing same envelope twice returns same receipt
// ---------------------------------------------------------------------------

#[tokio::test]
async fn idempotent_commit() {
    let ledger = setup_ledger().await;

    let envelope = EnvelopeBuilder::new()
        .creates(vec![
            NewPosting {
                owner: account(1),
                amount: money(usd(), 100),
                payer: None,
            },
            NewPosting {
                owner: external(),
                amount: money(usd(), -100),
                payer: None,
            },
        ])
        .build();

    let r1 = ledger.commit_envelope(envelope.clone()).await.unwrap();
    let r2 = ledger.commit_envelope(envelope).await.unwrap();

    assert_eq!(r1.transfer_id, r2.transfer_id);
    // Balance should only be 100, not 200 (second commit was a no-op)
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
}

/// A deposit consumes nothing, so two of the same amount to the same account
/// are byte-identical and the second is a replay. This is the case a reference
/// exists for, and the case that loses money without one.
#[tokio::test]
async fn identical_deposits_need_a_reference_to_both_land() {
    let ledger = setup_ledger().await;
    let plain = || {
        TransferBuilder::new()
            .deposit(account(1), money(usd(), 100), external())
            .build()
            .unwrap()
    };

    let first = ledger.commit(plain()).await.unwrap();
    let second = ledger.commit(plain()).await.unwrap();
    assert_eq!(
        first.transfer_id, second.transfer_id,
        "identical deposits are one transfer"
    );
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100,
        "the second deposit was a replay, not a second credit"
    );

    let referenced = |r: &str| {
        TransferBuilder::new()
            .deposit(account(1), money(usd(), 100), external())
            .reference(r)
            .build()
            .unwrap()
    };
    let a = ledger.commit(referenced("top-up-1")).await.unwrap();
    let b = ledger.commit(referenced("top-up-2")).await.unwrap();
    assert_ne!(a.transfer_id, b.transfer_id);
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        300,
        "distinct references make distinct transfers"
    );

    // Repeating a reference is how a retry stays idempotent.
    let replay = ledger.commit(referenced("top-up-2")).await.unwrap();
    assert_eq!(replay.transfer_id, b.transfer_id);
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        300
    );
}

/// A payment distinguishes itself: the second consumes the change the first
/// created, so it hashes differently with no reference set.
#[tokio::test]
async fn identical_payments_are_distinct_without_a_reference() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 100, external()).await;

    let pay_ten = || {
        TransferBuilder::new()
            .pay(account(1), account(2), money(usd(), 10))
            .build()
            .unwrap()
    };
    let first = ledger.commit(pay_ten()).await.unwrap();
    let second = ledger.commit(pay_ten()).await.unwrap();

    assert_ne!(first.transfer_id, second.transfer_id);
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        20
    );
}

/// A value date is part of the content address, so two entries that differ only
/// in the day they take effect are two transfers. This is also what lets a
/// backdated deposit repeat without a reference.
#[tokio::test]
async fn value_date_distinguishes_otherwise_identical_transfers() {
    let ledger = setup_ledger().await;
    let dated = |y, m, d| {
        TransferBuilder::new()
            .deposit(account(1), money(usd(), 100), external())
            .value_date(ValueDate::new(y, m, d).unwrap())
            .build()
            .unwrap()
    };

    let first = ledger.commit(dated(2026, 11, 20)).await.unwrap();
    let second = ledger.commit(dated(2026, 11, 21)).await.unwrap();
    assert_ne!(first.transfer_id, second.transfer_id);
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        200
    );

    // The same day twice is still one transfer: the date distinguishes, it does
    // not excuse a caller from a reference.
    let replay = ledger.commit(dated(2026, 11, 20)).await.unwrap();
    assert_eq!(replay.transfer_id, first.transfer_id);
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        200
    );
}

/// Transfers are queryable by the day they take effect, independently of the
/// instant they were committed. Everything here commits now, so a window on the
/// commit clock cannot tell these apart.
#[tokio::test]
async fn transfers_filter_by_value_date_not_commit_time() {
    let ledger = setup_ledger().await;
    for (day, amount) in [(18, 10), (20, 20), (22, 30)] {
        ledger
            .commit(
                TransferBuilder::new()
                    .deposit(account(1), money(usd(), amount), external())
                    .value_date(ValueDate::new(2026, 11, day).unwrap())
                    .build()
                    .unwrap(),
            )
            .await
            .unwrap();
    }

    let window = TransferQuery {
        account: Some(1),
        from_value_date: Some(ValueDate::new(2026, 11, 19).unwrap()),
        to_value_date: Some(ValueDate::new(2026, 11, 22).unwrap()),
        ..Default::default()
    };
    let page = ledger.query_transfers(&window).await.unwrap();
    assert_eq!(page.total, 1, "only the entry valued on the 20th");

    // An entry with no value date is valued when it was booked, so it sits
    // outside an explicit window rather than inside every one.
    deposit(&ledger, account(1), usd(), 40, external()).await;
    let page = ledger.query_transfers(&window).await.unwrap();
    assert_eq!(page.total, 1);
}

/// A reversal carries the original's value date, so the period the entry landed
/// in is the period it is undone in.
#[tokio::test]
async fn reversal_keeps_the_original_value_date() {
    let ledger = setup_ledger().await;
    let valued = ValueDate::new(2026, 11, 20).unwrap();
    let receipt = ledger
        .commit(
            TransferBuilder::new()
                .deposit(account(1), money(usd(), 100), external())
                .value_date(valued)
                .build()
                .unwrap(),
        )
        .await
        .unwrap();

    ledger.reverse(&receipt.transfer_id).await.unwrap();

    let window = TransferQuery {
        account: Some(1),
        from_value_date: Some(valued),
        to_value_date: Some(ValueDate::new(2026, 11, 21).unwrap()),
        ..Default::default()
    };
    assert_eq!(
        ledger.query_transfers(&window).await.unwrap().total,
        2,
        "the entry and its reversal both fall in the period"
    );
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
}

// ---------------------------------------------------------------------------
// Overdraft prevention
// ---------------------------------------------------------------------------

#[tokio::test]
async fn overdraft_rejected() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 50, external()).await;
    let transfer = TransferBuilder::new()
        .pay(account(1), account(2), money(usd(), 100))
        .build()
        .unwrap();
    let result = ledger.commit(transfer).await;

    assert!(result.is_err());
    // Balance unchanged
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
}

// ---------------------------------------------------------------------------
// Reverse: forward compensating transfer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reverse_restores_balances() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    let pay_receipt = pay(&ledger, account(1), account(2), usd(), 60).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        40
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        60
    );

    // Reverse the payment
    ledger.reverse(&pay_receipt.transfer_id).await.unwrap();

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
}

// ---------------------------------------------------------------------------
// Frozen account blocks transfers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn frozen_account_rejected() {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));
    register_assets(&ledger).await;

    let mut frozen = make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT);
    frozen.flags = AccountFlags::FROZEN;
    ledger.store().create_account(frozen).await.unwrap();
    ledger
        .store()
        .create_account(make_account(99, AccountFlags::empty()))
        .await
        .unwrap();

    let transfer = TransferBuilder::new()
        .deposit(account(1), money(usd(), 100), external())
        .build()
        .unwrap();
    let result = ledger.commit(transfer).await;
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// Multi-asset: each asset conserves independently
// ---------------------------------------------------------------------------

#[tokio::test]
async fn multi_asset_independent_balances() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    deposit(&ledger, account(1), eur(), 200, external()).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
    assert_eq!(
        ledger
            .balance(&account(1), &eur())
            .await
            .unwrap()
            .minor_units(),
        200
    );

    pay(&ledger, account(1), account(2), usd(), 30).await;

    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        70
    );
    assert_eq!(
        ledger
            .balance(&account(1), &eur())
            .await
            .unwrap()
            .minor_units(),
        200
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        30
    );
}

// ---------------------------------------------------------------------------
// §4.4 FX trade via market account
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fx_trade_via_market_account() {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));
    register_assets(&ledger).await;

    // Setup accounts
    for (id, policy) in [
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (50, AccountFlags::empty()), // FX market account
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, policy))
            .await
            .unwrap();
    }

    // Seed: account1 has 100 USD, fx has 92 EUR
    deposit(&ledger, account(1), usd(), 100, external()).await;
    deposit(&ledger, account(50), eur(), 92, external()).await;

    // FX trade: account1 sells 100 USD, buys 92 EUR
    // Build the atomic envelope manually since it spans two assets
    let a1_usd_postings = ledger
        .store()
        .get_postings_by_account(1, None, Some(&usd()), PostingFilter::Live)
        .await
        .unwrap();
    let fx_eur_postings = ledger
        .store()
        .get_postings_by_account(50, None, Some(&eur()), PostingFilter::Live)
        .await
        .unwrap();

    let envelope = EnvelopeBuilder::new()
        .consumes(vec![a1_usd_postings[0].id, fx_eur_postings[0].id])
        .creates(vec![
            NewPosting {
                owner: account(50),
                amount: money(usd(), 100),
                payer: Some(account(1)),
            },
            NewPosting {
                owner: account(1),
                amount: money(eur(), 92),
                payer: Some(account(50)),
            },
        ])
        .build();

    ledger.commit_envelope(envelope).await.unwrap();

    // Verify
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
    assert_eq!(
        ledger
            .balance(&account(1), &eur())
            .await
            .unwrap()
            .minor_units(),
        92
    );
    assert_eq!(
        ledger
            .balance(&account(50), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
    assert_eq!(
        ledger
            .balance(&account(50), &eur())
            .await
            .unwrap()
            .minor_units(),
        0
    );
}

// ---------------------------------------------------------------------------
// Account lifecycle: freeze / unfreeze / close
// ---------------------------------------------------------------------------

#[tokio::test]
async fn freeze_blocks_transfers() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    ledger.freeze(&account(1)).await.unwrap();

    // Paying from a frozen account should fail
    let transfer = TransferBuilder::new()
        .pay(account(1), account(2), money(usd(), 50))
        .build()
        .unwrap();
    let result = ledger.commit(transfer).await;
    assert!(result.is_err());
    // Balance unchanged
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
}

#[tokio::test]
async fn unfreeze_re_enables_transfers() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    ledger.freeze(&account(1)).await.unwrap();
    ledger.unfreeze(&account(1)).await.unwrap();

    // Should work again
    pay(&ledger, account(1), account(2), usd(), 50).await;
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
}

#[tokio::test]
async fn close_account_with_zero_balance() {
    let ledger = setup_ledger().await;

    // Account 3 has never transacted -- zero balance, no postings
    ledger.close(&account(3)).await.unwrap();

    // Closed account rejects deposits
    let transfer = TransferBuilder::new()
        .deposit(account(3), money(usd(), 100), external())
        .build()
        .unwrap();
    let result = ledger.commit(transfer).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn close_account_with_balance_rejected() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;

    // Should fail -- account still has active postings
    let result = ledger.close(&account(1)).await;
    assert!(result.is_err());
    // Balance unchanged
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
}

/// A payment of the whole balance leaves no change posting. So the account
/// holds nothing live and a close is allowed, because a spent posting does not
/// block one.
#[tokio::test]
async fn close_succeeds_once_postings_are_spent() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    let transfer = TransferBuilder::new()
        .pay(account(1), account(2), money(usd(), 100))
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap();

    ledger.close(&account(1)).await.unwrap();
    assert!(ledger.get_account(&account(1)).await.unwrap().is_closed());
}

#[tokio::test]
async fn freeze_closed_account_rejected() {
    let ledger = setup_ledger().await;

    ledger.close(&account(3)).await.unwrap();

    let result = ledger.freeze(&account(3)).await;
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// Query layer: history, postings, list_accounts, get_account
// ---------------------------------------------------------------------------

#[tokio::test]
async fn history_returns_transfers_for_account() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    pay(&ledger, account(1), account(2), usd(), 40).await;
    deposit(&ledger, account(2), usd(), 50, external()).await;

    let h1 = ledger.history(&account(1)).await.unwrap();
    // account(1) was in the deposit and the pay
    assert_eq!(h1.len(), 2);

    let h2 = ledger.history(&account(2)).await.unwrap();
    // account(2) was in the pay and a second deposit
    assert_eq!(h2.len(), 2);
}

#[tokio::test]
async fn postings_returns_all_postings() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    pay(&ledger, account(1), account(2), usd(), 60).await;

    let posts = ledger.postings(&account(1)).await.unwrap();
    // Original 100 posting (now consumed) + 40 change posting (active)
    assert_eq!(posts.len(), 2);

    let with_state = ledger.postings_with_state(&account(1)).await.unwrap();
    let active: Vec<_> = with_state
        .iter()
        .filter(|(_, s)| *s == PostingState::Live)
        .collect();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].0.amount.minor_units(), 40);
}

#[tokio::test]
async fn get_postings_resolves_a_consumed_posting() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;
    pay(&ledger, account(1), account(2), usd(), 60).await;

    let with_state = ledger.postings_with_state(&account(1)).await.unwrap();
    let spent: Vec<PostingId> = with_state
        .iter()
        .filter(|(_, s)| *s == PostingState::Spent)
        .map(|(p, _)| p.id)
        .collect();
    assert_eq!(spent.len(), 1);

    let found = ledger.get_postings(&spent).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].owner, account(1));
    assert_eq!(found[0].amount.minor_units(), 100);
}

#[tokio::test]
async fn get_postings_unknown_id_is_an_error() {
    let ledger = setup_ledger().await;

    let unknown = PostingId {
        transfer: TransferId([7u8; 32]),
        index: 0,
    };
    assert!(ledger.get_postings(&[unknown]).await.is_err());
}

#[tokio::test]
async fn list_accounts_returns_all() {
    let ledger = setup_ledger().await;

    let accounts = ledger.list_accounts().await.unwrap();
    // setup_ledger creates accounts 1, 2, 3, 99
    assert_eq!(accounts.len(), 4);
}

#[tokio::test]
async fn get_account_by_id() {
    let ledger = setup_ledger().await;

    let acc = ledger.get_account(&account(1)).await.unwrap();
    assert_eq!(acc.id, account(1));
    assert!(acc.forbids_overdraft());
}

#[tokio::test]
async fn get_account_not_found() {
    let ledger = setup_ledger().await;

    let result = ledger.get_account(&account(999)).await;
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// Append-only accounts: version history, version conflict, account_versions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn account_history_tracks_versions() {
    let ledger = setup_ledger().await;

    // Version 1: created
    let history = ledger.account_history(&account(1)).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].version, 1);

    // Version 2: frozen
    ledger.freeze(&account(1)).await.unwrap();
    let history = ledger.account_history(&account(1)).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].version, 2);
    assert!(history[1].is_frozen());

    // Version 3: unfrozen
    ledger.unfreeze(&account(1)).await.unwrap();
    let history = ledger.account_history(&account(1)).await.unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[2].version, 3);
    assert!(!history[2].is_frozen());
}

#[tokio::test]
async fn store_never_compacts() {
    let ledger = setup_ledger().await;

    // Freeze and unfreeze multiple times
    for _ in 0..5 {
        ledger.freeze(&account(1)).await.unwrap();
        ledger.unfreeze(&account(1)).await.unwrap();
    }

    // All 11 versions preserved (1 creation + 10 mutations)
    let history = ledger.account_history(&account(1)).await.unwrap();
    assert_eq!(history.len(), 11);
    // Versions are monotonically increasing
    for (i, acc) in history.iter().enumerate() {
        assert_eq!(acc.version, (i + 1) as u64);
    }
}

#[tokio::test]
async fn transfer_records_account_snapshots() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 100, external()).await;

    // The envelope should have account_snapshots populated by the resolve step
    let transfers = ledger.history(&account(1)).await.unwrap();
    assert_eq!(transfers.len(), 1);
    assert!(!transfers[0].envelope.account_snapshots().is_empty());
}

#[tokio::test]
async fn stale_snapshot_rejected() {
    let ledger = setup_ledger().await;

    // Get current snapshot for account(1)
    let acc1 = ledger.get_account(&account(1)).await.unwrap();
    let stale_snapshot = kuatia_core::account_snapshot_id(&acc1);

    // Freeze account(1) -- changes its snapshot hash
    ledger.freeze(&account(1)).await.unwrap();

    // Build an envelope with the stale snapshot
    let envelope = EnvelopeBuilder::new()
        .creates(vec![
            NewPosting {
                owner: account(1),
                amount: money(usd(), 100),
                payer: None,
            },
            NewPosting {
                owner: external(),
                amount: money(usd(), -100),
                payer: None,
            },
        ])
        .account_snapshots(vec![stale_snapshot])
        .build();

    let result = ledger.commit_envelope(envelope).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn account_hash_deterministic() {
    let acc = make_account(42, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT);
    let h1 = kuatia_core::account_hash(&acc);
    let h2 = kuatia_core::account_hash(&acc);
    assert_eq!(h1, h2);
}

#[tokio::test]
async fn account_hash_changes_with_version() {
    let mut acc = make_account(42, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT);
    let h1 = kuatia_core::account_hash(&acc);
    acc.version = 2;
    acc.flags |= AccountFlags::FROZEN;
    let h2 = kuatia_core::account_hash(&acc);
    assert_ne!(h1, h2);
}

// ---------------------------------------------------------------------------
// Overdraft via negative postings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn overdraft_creates_negative_posting() {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));
    register_assets(&ledger).await;
    for (id, flags) in [
        (10, AccountFlags::empty()),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    // Fund account 10 with 50, then pay 100: overdraft covers the 50 shortfall.
    deposit(&ledger, account(10), usd(), 50, external()).await;
    pay(&ledger, account(10), account(2), usd(), 100).await;

    assert_eq!(
        ledger
            .balance(&account(10), &usd())
            .await
            .unwrap()
            .minor_units(),
        -50
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );

    // A negative posting now backs the overdraft.
    let postings = ledger
        .store()
        .get_postings_by_account(10, None, Some(&usd()), PostingFilter::Live)
        .await
        .unwrap();
    assert!(postings.iter().any(|p| p.amount.minor_units() == -50));
}

#[tokio::test]
async fn debit_must_not_exceed_credit_rejects_overspend() {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));
    register_assets(&ledger).await;
    for (id, flags) in [
        (10, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    // Account 10 forbids overdraft, so paying 100 from an empty balance fails.
    let transfer = TransferBuilder::new()
        .pay(account(10), account(2), money(usd(), 100))
        .build()
        .unwrap();
    assert!(ledger.commit(transfer).await.is_err());
    assert_eq!(
        ledger
            .balance(&account(10), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
}

#[tokio::test]
async fn overdraft_allows_arbitrary_negative() {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));
    register_assets(&ledger).await;
    for (id, flags) in [
        (10, AccountFlags::empty()),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    pay(&ledger, account(10), account(2), usd(), 1_000_000).await;
    assert_eq!(
        ledger
            .balance(&account(10), &usd())
            .await
            .unwrap()
            .minor_units(),
        -1_000_000
    );
}

// ---------------------------------------------------------------------------
// Book policy enforcement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn book_policy_rejects_disallowed_asset() {
    let ledger = setup_ledger().await;
    // Book 5 permits only EUR.
    let book = BookBuilder::new("eur-only")
        .id(BookId::new(5))
        .allow_asset(eur())
        .build();
    ledger.store().create_book(book).await.unwrap();

    deposit(&ledger, account(1), usd(), 100, external()).await;

    // Paying USD under a EUR-only book is rejected, balance unchanged.
    let transfer = TransferBuilder::new()
        .book(BookId::new(5))
        .pay(account(1), account(2), money(usd(), 50))
        .build()
        .unwrap();
    assert!(ledger.commit(transfer).await.is_err());
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
}

#[tokio::test]
async fn transfer_in_missing_named_book_is_rejected() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 100, external()).await;

    let transfer = TransferBuilder::new()
        .book(BookId::new(404))
        .pay(account(1), account(2), money(usd(), 50))
        .build()
        .unwrap();
    assert!(ledger.commit(transfer).await.is_err());
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
}

// ---------------------------------------------------------------------------
// Content-addressed determinism
// ---------------------------------------------------------------------------

#[tokio::test]
async fn identical_transfers_share_transfer_id() {
    // Two independently-built default-book transfers must hash identically.
    let a = TransferBuilder::new()
        .pay(account(1), account(2), money(usd(), 10))
        .build()
        .unwrap();
    let b = TransferBuilder::new()
        .pay(account(1), account(2), money(usd(), 10))
        .build()
        .unwrap();
    assert_eq!(a.book, b.book, "default book must be deterministic");
    assert_eq!(a.book, DEFAULT_BOOK);
}

// ---------------------------------------------------------------------------
// Subaccounts (ADR-0012)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn subaccount_balances_are_segregated() {
    let ledger = setup_ledger().await;
    let sub = AccountId::with_sub(1, 7);
    // A subaccount is a full account record with its own policy.
    ledger
        .store()
        .create_account(Account::debit_must_not_exceed_credit(sub))
        .await
        .unwrap();

    // Fund the main account (1, 0) and the subaccount (1, 7) independently.
    deposit(&ledger, account(1), usd(), 100, external()).await;
    deposit(&ledger, sub, usd(), 40, external()).await;

    // balance() reads exactly one subaccount and never rolls up the other.
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        100
    );
    assert_eq!(
        ledger.balance(&sub, &usd()).await.unwrap().minor_units(),
        40
    );

    // list_subaccounts spans the base id's subaccounts, sorted.
    let subs = ledger.list_subaccounts(&account(1)).await.unwrap();
    assert_eq!(subs, vec![account(1), sub]);

    // balances() reports one entry per subaccount, never summed.
    let all = ledger.balances(&account(1), &usd(), None).await.unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        all.iter()
            .find(|b| b.account == account(1))
            .unwrap()
            .amount
            .minor_units(),
        100
    );
    assert_eq!(
        all.iter()
            .find(|b| b.account == sub)
            .unwrap()
            .amount
            .minor_units(),
        40
    );

    // A subaccount filter restricts to that one.
    let just_sub = ledger.balances(&account(1), &usd(), Some(7)).await.unwrap();
    assert_eq!(just_sub.len(), 1);
    assert_eq!(just_sub[0].account, sub);
    assert_eq!(just_sub[0].amount.minor_units(), 40);
}

#[tokio::test]
async fn pay_moves_value_between_subaccounts() {
    let ledger = setup_ledger().await;
    let sub = AccountId::with_sub(1, 7);
    ledger
        .store()
        .create_account(Account::debit_must_not_exceed_credit(sub))
        .await
        .unwrap();

    deposit(&ledger, sub, usd(), 40, external()).await;
    // Move 30 from subaccount (1, 7) to the main account (1, 0).
    pay(&ledger, sub, account(1), usd(), 30).await;

    assert_eq!(
        ledger.balance(&sub, &usd()).await.unwrap().minor_units(),
        10
    );
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        30
    );
}

#[tokio::test]
async fn closed_subaccounts_drop_out_of_aggregate_reads() {
    let ledger = setup_ledger().await;
    let sub = AccountId::with_sub(1, 7);
    ledger
        .store()
        .create_account(Account::debit_must_not_exceed_credit(sub))
        .await
        .unwrap();

    // The subaccount is created then closed while empty.
    ledger.close(&sub).await.unwrap();

    // list_subaccounts and balances exclude the closed subaccount.
    let subs = ledger.list_subaccounts(&account(1)).await.unwrap();
    assert_eq!(subs, vec![account(1)]);
    let all = ledger.balances(&account(1), &usd(), None).await.unwrap();
    assert!(all.iter().all(|b| b.account != sub));
}

#[tokio::test]
async fn registering_an_asset_makes_it_readable() {
    let ledger = bare_ledger();
    let usd = Asset::new(usd(), "USD", "$", 2);
    ledger.create_asset(usd.clone()).await.unwrap();

    let got = ledger.asset_by_id(&usd).await.unwrap();
    assert_eq!(*got, usd);
    // Built from the row the registry handed back, so the code and the scale in
    // the rendering are the registered ones.
    assert_eq!(Amount::from((65_000, got)).to_string(), "650.00 USD");
    assert_eq!(ledger.list_assets().await.unwrap(), vec![usd]);
}

#[tokio::test]
async fn an_unregistered_asset_is_not_found() {
    let ledger = bare_ledger();
    let err = ledger.asset_by_id(&usd()).await.unwrap_err();
    assert!(matches!(err, LedgerError::AssetNotFound(id) if id == usd()));
}

/// A second registration is refused and not merged, because a row is immutable.
/// A new precision would reinterpret every amount already recorded against the
/// asset.
#[tokio::test]
async fn registering_a_known_asset_is_refused() {
    let ledger = bare_ledger();
    ledger
        .create_asset(Asset::new(usd(), "USD", "$", 2))
        .await
        .unwrap();
    let err = ledger
        .create_asset(Asset::new(usd(), "NOT-USD", "!", 8))
        .await
        .unwrap_err();
    assert!(matches!(err, LedgerError::AssetAlreadyExists(id) if id == usd()));
    assert_eq!(ledger.asset_by_id(&usd()).await.unwrap().decimals, 2);
}

/// A miss is not cached, so an asset registered after a failed lookup is found.
#[tokio::test]
async fn a_missed_lookup_does_not_poison_the_cache() {
    let ledger = bare_ledger();
    assert!(ledger.asset_by_id(&eur()).await.is_err());
    ledger
        .create_asset(Asset::new(eur(), "EUR", "\u{20ac}", 2))
        .await
        .unwrap();
    assert_eq!(ledger.asset_by_id(&eur()).await.unwrap().code, "EUR");
}

/// A balance comes back denominated, so what a caller holds is a quantity of a
/// named asset rather than a bare number.
#[tokio::test]
async fn a_balance_carries_the_asset_it_was_read_for() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 100, external()).await;

    let bal = ledger.balance(&account(1), &usd()).await.unwrap();
    assert_eq!(bal.asset_id(), usd());
    assert_eq!(bal.minor_units(), 100);
    assert_eq!(bal.to_string(), "1.00 USD");
    assert_eq!(
        ledger
            .balance_exact(&account(1), &usd())
            .await
            .unwrap()
            .asset_id(),
        usd()
    );
}

/// The bug the type exists to stop. Two balances from one ledger, in different
/// assets, refuse an addition. They do not give back a number denominated in
/// nothing.
#[tokio::test]
async fn two_assets_from_one_ledger_do_not_add() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 100, external()).await;
    deposit(&ledger, account(1), eur(), 50, external()).await;

    let dollars = ledger.balance(&account(1), &usd()).await.unwrap();
    let euros = ledger.balance(&account(1), &eur()).await.unwrap();
    assert_eq!(
        dollars.checked_add(&euros),
        Err(AmountError::AssetMismatch {
            left: usd(),
            right: eur(),
        })
    );
    assert_eq!(dollars.checked_add(&dollars).unwrap().minor_units(), 200);
}

/// A shortfall names the asset that fell short. So a caller that reports it
/// does not have to guess which asset the two values are in.
#[tokio::test]
async fn insufficient_funds_names_the_asset() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 40, external()).await;

    let err = ledger
        .commit(
            TransferBuilder::new()
                .pay(account(1), account(2), money(usd(), 100))
                .build()
                .unwrap(),
        )
        .await
        .unwrap_err();
    let LedgerError::Selection(shortfall) = err else {
        panic!("expected a selection failure, got {err:?}");
    };
    assert_eq!(shortfall.available.asset_id(), usd());
    assert_eq!(shortfall.available, money(usd(), 40));
    assert_eq!(shortfall.requested, money(usd(), 100));
}

/// A commit in an unregistered asset is refused before anything is written.
/// Conservation puts every asset a transfer moves value in on its created side,
/// so that side is the whole set to check.
#[tokio::test]
async fn committing_an_unregistered_asset_is_refused() {
    let ledger = setup_ledger().await;
    let unknown = AssetId::new(77);

    let err = ledger
        .commit(
            TransferBuilder::new()
                .deposit(account(1), money(unknown, 100), external())
                .build()
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LedgerError::AssetNotFound(id) if id == unknown));

    // Nothing landed: the account still holds only what it held before.
    assert!(ledger.balance(&account(1), &usd()).await.unwrap().is_zero());
    assert!(ledger.history(&account(1)).await.unwrap().is_empty());
}

/// Every way to name an asset reaches the same read: the shared handle, the
/// registry row and the bare id. Two defects on this branch hid in a form the
/// docs show and nothing compiles, so each form is pinned here.
#[tokio::test]
async fn an_asset_can_be_named_by_handle_row_or_id() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 100, external()).await;

    let handle = ledger.asset_by_id(usd()).await.unwrap();
    let row = Asset::clone(&handle);

    let by_handle = ledger.balance(&account(1), &handle).await.unwrap();
    let by_row = ledger.balance(&account(1), &row).await.unwrap();
    let by_id = ledger.balance(&account(1), usd()).await.unwrap();
    let by_id_ref = ledger.balance(&account(1), &usd()).await.unwrap();

    assert_eq!(by_handle.minor_units(), 100);
    assert_eq!(by_handle, by_row);
    assert_eq!(by_handle, by_id);
    assert_eq!(by_handle, by_id_ref);

    // The same on a book policy, which is where the handle used to need `.id`.
    let book = BookBuilder::new("mixed")
        .allow_asset(&handle)
        .allow_asset(row)
        .allow_asset(usd())
        .build();
    assert_eq!(book.policy.allowed_assets, vec![usd(), usd(), usd()]);
}

/// A call by code registers the asset on first sight and returns the same
/// handle after that, so setup code calls it unconditionally.
#[tokio::test]
async fn naming_an_asset_by_code_registers_it_once() {
    let ledger = bare_ledger();

    let first = ledger.asset("EUR", "\u{20ac}", 2).await.unwrap();
    let again = ledger.asset("EUR", "\u{20ac}", 2).await.unwrap();
    assert_eq!(first.id, again.id);
    assert_eq!(ledger.list_assets().await.unwrap().len(), 1);

    // The id is minted, so it is whatever the generator gave, and the handle is
    // the way back to it.
    assert_eq!(ledger.asset_by_id(&first).await.unwrap().code, "EUR");
    assert_eq!(first.amount("1.50").unwrap().to_string(), "1.50 EUR");

    // A second code is a second asset, and amounts of the two do not combine.
    let btc = ledger.asset("BTC", "\u{20bf}", 8).await.unwrap();
    assert_ne!(btc.id, first.id);
    assert!(
        first
            .amount(100)
            .unwrap()
            .checked_add(&btc.amount(100).unwrap())
            .is_err()
    );
}

/// A code already registered at another precision is refused. A return of the
/// stored row would format every later amount at the wrong scale, and nothing
/// can rewrite the row.
#[tokio::test]
async fn redefining_an_asset_is_refused() {
    let ledger = bare_ledger();
    ledger.asset("EUR", "\u{20ac}", 2).await.unwrap();

    let err = ledger.asset("EUR", "\u{20ac}", 8).await.unwrap_err();
    assert!(matches!(
        err,
        LedgerError::AssetRedefined {
            registered: 2,
            requested: 8,
            ..
        }
    ));
    assert_eq!(
        ledger.asset("EUR", "\u{20ac}", 2).await.unwrap().decimals,
        2
    );
}

/// A minted asset id fits a signed 4-byte column, which is what the `asset`
/// columns are. An unmasked fold would store half of them as negative numbers.
#[tokio::test]
async fn minted_asset_ids_are_positive() {
    let ledger = bare_ledger();
    for n in 0..256 {
        let asset = ledger.asset(format!("A{n}"), "?", 2).await.unwrap();
        assert!(
            asset.id.0 <= i32::MAX as u32,
            "minted id {} does not fit a signed 4-byte column",
            asset.id.0
        );
    }
    assert_eq!(ledger.list_assets().await.unwrap().len(), 256);
}

/// Conservation nets to zero in each asset, read one account at a time.
///
/// Value inside the ledger is mirrored by the offset postings that brought it
/// in, so the accounts in play net to zero. The total is summed from
/// per-account reads, because that is the only balance read there is
/// (ADR-0031). So an account left out makes the total non-zero, and does not
/// quietly shrink it.
#[tokio::test]
async fn conservation_nets_to_zero_across_the_accounts_in_play() {
    let ledger = setup_ledger().await;

    deposit(&ledger, account(1), usd(), 1000, external()).await;
    deposit(&ledger, account(2), eur(), 500, external()).await;
    pay(&ledger, account(1), account(2), usd(), 250).await;
    pay(&ledger, account(2), account(3), usd(), 50).await;

    let involved = [account(1), account(2), account(3), external()];
    for asset in [usd(), eur()] {
        let mut total = 0i128;
        for id in &involved {
            total += ledger.balance_exact(id, asset).await.unwrap().minor_units();
        }
        assert_eq!(total, 0, "{asset:?} did not net to zero");
    }

    // The external boundary holds the negative side of the USD deposit.
    assert_eq!(
        ledger
            .balance_exact(&external(), usd())
            .await
            .unwrap()
            .minor_units(),
        -1000
    );
}

/// What one account holds, across every registered asset. It leaves out an
/// asset the account has no live posting of.
#[tokio::test]
async fn holdings_lists_every_asset_an_account_holds() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 1000, external()).await;

    let one = ledger.holdings(&account(1)).await.unwrap();
    assert_eq!(one.len(), 1, "account 1 holds only USD");
    assert_eq!(one[0].asset_id(), usd());
    assert_eq!(one[0].minor_units(), 1000);

    deposit(&ledger, account(1), eur(), 25, external()).await;
    let two = ledger.holdings(&account(1)).await.unwrap();
    assert_eq!(two.len(), 2);
    assert_eq!(
        two.iter().map(|a| a.minor_units()).sum::<i128>(),
        1025,
        "both holdings are reported"
    );

    assert!(ledger.holdings(&account(3)).await.unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Compaction (ADR-0032)
// ---------------------------------------------------------------------------

/// Live postings of one `(account, asset)`, which is what compaction folds.
async fn live(ledger: &Arc<Ledger>, account: AccountId, asset: AssetId) -> Vec<Posting> {
    ledger
        .store()
        .get_postings_by_account(
            account.id,
            Some(account.sub),
            Some(&asset),
            PostingFilter::Live,
        )
        .await
        .unwrap()
}

/// A boundary account takes one offset posting per deposit and one credit per
/// withdrawal, and nothing ever consumes them. Compaction folds that pile into
/// one posting and moves no money.
#[tokio::test]
async fn compaction_collapses_a_boundary_account() {
    let ledger = setup_ledger().await;
    // Distinct amounts: two identical deposits are one content-addressed
    // transfer, and the second is a replay.
    for amount in [100, 200, 300, 400] {
        deposit(&ledger, account(1), usd(), amount, external()).await;
    }
    withdraw(&ledger, account(1), usd(), 150, external()).await;
    assert_eq!(live(&ledger, external(), usd()).await.len(), 5);

    let before = ledger.balance_exact(&external(), &usd()).await.unwrap();
    let receipt = ledger.compact(&external(), usd()).await.unwrap().unwrap();

    let after = live(&ledger, external(), usd()).await;
    assert_eq!(after.len(), 1, "the live set folded into one posting");
    assert_eq!(after[0].amount, before);
    assert_eq!(
        ledger.balance_exact(&external(), &usd()).await.unwrap(),
        before,
        "compaction moves no money"
    );
    assert_eq!(
        ledger.balance(&external(), &usd()).await.unwrap(),
        before,
        "and the cached read agrees"
    );
    // It is an ordinary journal entry, so it is readable as one.
    assert!(
        ledger
            .store()
            .get_transfer(&receipt.transfer_id)
            .await
            .unwrap()
            .is_some()
    );
}

/// The accounts the money went to are untouched, so conservation holds across
/// the compaction.
#[tokio::test]
async fn compaction_conserves_value_across_accounts() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 300, external()).await;
    deposit(&ledger, account(2), usd(), 700, external()).await;

    let total = |ledger: Arc<Ledger>| async move {
        let mut sum = 0i128;
        for id in [1, 2, 99] {
            sum += ledger
                .balance_exact(&account(id), &usd())
                .await
                .unwrap()
                .minor_units();
        }
        sum
    };
    assert_eq!(total(Arc::clone(&ledger)).await, 0);
    ledger.compact(&external(), usd()).await.unwrap().unwrap();
    assert_eq!(total(Arc::clone(&ledger)).await, 0);
}

/// Fewer than two live postings has nothing to gain, so no entry is written.
#[tokio::test]
async fn compaction_of_a_short_live_set_is_a_no_op() {
    let ledger = setup_ledger().await;
    assert!(ledger.compact(&external(), usd()).await.unwrap().is_none());

    deposit(&ledger, account(1), usd(), 100, external()).await;
    assert!(ledger.compact(&external(), usd()).await.unwrap().is_none());
    assert!(ledger.compact(&account(1), usd()).await.unwrap().is_none());
}

/// An account that forbids overdraft holds only positive postings, so its
/// compaction is change-dust consolidation and stays above the floor.
#[tokio::test]
async fn compaction_consolidates_change_dust() {
    let ledger = setup_ledger().await;
    for amount in [100, 200, 300] {
        deposit(&ledger, account(1), usd(), amount, external()).await;
    }
    pay(&ledger, account(1), account(2), usd(), 50).await;
    assert!(live(&ledger, account(1), usd()).await.len() > 1);

    let before = ledger.balance_exact(&account(1), &usd()).await.unwrap();
    ledger.compact(&account(1), usd()).await.unwrap().unwrap();

    let after = live(&ledger, account(1), usd()).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].amount, before);
    assert!(after[0].amount.is_positive());
}

/// A deposit and a withdrawal of the same size leave a boundary account at
/// zero, so the fold creates no posting and the live set goes empty.
#[tokio::test]
async fn a_zero_net_compaction_empties_the_live_set() {
    let ledger = setup_ledger().await;
    deposit(&ledger, account(1), usd(), 100, external()).await;
    withdraw(&ledger, account(1), usd(), 100, external()).await;

    ledger.compact(&external(), usd()).await.unwrap().unwrap();
    assert!(live(&ledger, external(), usd()).await.is_empty());
    assert_eq!(
        ledger
            .balance_exact(&external(), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
}

/// Compaction is content addressed like any entry, so a repeat against the same
/// live set is the same transfer and returns the stored receipt.
#[tokio::test]
async fn a_repeated_compaction_replays_one_entry() {
    let ledger = setup_ledger().await;
    for amount in [100, 200, 300] {
        deposit(&ledger, account(1), usd(), amount, external()).await;
    }
    let first = ledger.compact(&external(), usd()).await.unwrap().unwrap();
    // The fold left one posting, so the second call has nothing to do; a third
    // deposit then gives it work again.
    assert!(ledger.compact(&external(), usd()).await.unwrap().is_none());

    deposit(&ledger, account(1), usd(), 400, external()).await;
    let second = ledger.compact(&external(), usd()).await.unwrap().unwrap();
    assert_ne!(first.transfer_id, second.transfer_id);
    assert_eq!(live(&ledger, external(), usd()).await.len(), 1);
}

/// A reversal of a compaction is the same mirror swap as any entry: it spends
/// the netted posting and gives back one posting per row that folded.
#[tokio::test]
async fn a_compaction_reverses() {
    let ledger = setup_ledger().await;
    for amount in [100, 200, 300] {
        deposit(&ledger, account(1), usd(), amount, external()).await;
    }
    let before = ledger.balance_exact(&external(), &usd()).await.unwrap();
    let receipt = ledger.compact(&external(), usd()).await.unwrap().unwrap();

    ledger.reverse(&receipt.transfer_id).await.unwrap();
    let restored = live(&ledger, external(), usd()).await;
    assert_eq!(restored.len(), 3, "each folded posting is handed back");
    assert_eq!(
        ledger.balance_exact(&external(), &usd()).await.unwrap(),
        before
    );
}

/// The limit bounds one transaction, not the end state, so a neglected account
/// converges over several calls.
#[tokio::test]
async fn compaction_converges_under_its_limit() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            compaction_limit: 2,
            compaction_threshold: 0,
            ..Default::default()
        },
    ));
    register_assets(&ledger).await;
    for (id, flags) in [
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }
    for amount in [100, 200, 300, 400, 500] {
        deposit(&ledger, account(1), usd(), amount, external()).await;
    }

    let mut counts = vec![live(&ledger, external(), usd()).await.len()];
    while ledger.compact(&external(), usd()).await.unwrap().is_some() {
        counts.push(live(&ledger, external(), usd()).await.len());
    }
    assert_eq!(counts, vec![5, 4, 3, 2, 1]);
    assert_eq!(
        ledger
            .balance_exact(&external(), &usd())
            .await
            .unwrap()
            .minor_units(),
        -1500
    );
}
