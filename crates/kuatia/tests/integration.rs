#![allow(missing_docs)]

use std::sync::Arc;

use kuatia::error::LedgerError;
use kuatia::ledger::{Ledger, ProjectionConfig};
use kuatia::mem_store::InMemoryStore;
use kuatia::store::{PostingScope, TransferQuery};
use kuatia_core::*;
use std::collections::BTreeMap;

/// A balance as a signed figure, so a net debit reads negative.
/// [`Amount::minor_units`] is a magnitude now, so a fixture that means "net
/// debit 50" has to say which way it points, and this is where it says it.
fn net(amount: &Amount) -> i128 {
    kuatia_core::internals::signed(amount).minor_units()
}

/// An amount of `asset` in minor units. An amount compares by asset id, and the
/// tests register these same ids. So a row built here is equivalent to one read
/// back from the registry.
fn money<V>(asset: AssetId, value: V) -> Amount
where
    Amount: TryFrom<(V, Arc<Asset>)>,
    <Amount as TryFrom<(V, Arc<Asset>)>>::Error: std::fmt::Debug,
{
    Amount::try_from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
        .expect("a non-negative test amount")
}

fn usd() -> AssetId {
    AssetId::new(1)
}

fn eur() -> AssetId {
    AssetId::new(2)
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
    to: impl Into<AccountId>,
    asset: AssetId,
    amount: i64,
    ext: impl Into<AccountId>,
) -> Receipt {
    let transfer = TransferBuilder::new()
        .transfer(ext, to, money(asset, amount))
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap()
}

/// Helper: pay via commit()
async fn pay(
    ledger: &Arc<Ledger>,
    from: impl Into<AccountId>,
    to: impl Into<AccountId>,
    asset: AssetId,
    amount: i64,
) -> Receipt {
    let transfer = TransferBuilder::new()
        .transfer(from, to, money(asset, amount))
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap()
}

/// Helper: withdraw via commit()
async fn withdraw(
    ledger: &Arc<Ledger>,
    from: impl Into<AccountId>,
    asset: AssetId,
    amount: i64,
    ext: impl Into<AccountId>,
) -> Receipt {
    let transfer = TransferBuilder::new()
        .transfer(from, ext, money(asset, amount))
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

    deposit(&ledger, 1, usd(), 100, 99).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -100);
}

// ---------------------------------------------------------------------------
// §4.2 Internal transfer with change
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pay_with_change() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    pay(&ledger, 1, 2, usd(), 50).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 50);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 50);
    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -100);
}

// ---------------------------------------------------------------------------
// §4.3 Multi-hop
// ---------------------------------------------------------------------------

#[tokio::test]
async fn multi_hop_transfer() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    pay(&ledger, 1, 2, usd(), 50).await;
    pay(&ledger, 2, 3, usd(), 20).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 50);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 30);
    assert_eq!(ledger.balance(3, &usd()).await.unwrap().minor_units(), 20);
    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -100);
}

// ---------------------------------------------------------------------------
// §4.5 Withdrawal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn withdrawal_reduces_external_liability() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    withdraw(&ledger, 1, usd(), 50, 99).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 50);
    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -50);
}

// ---------------------------------------------------------------------------
// Full round-trip: deposit -> pay -> withdraw -> verify total = 0
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_round_trip() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    pay(&ledger, 1, 2, usd(), 60).await;
    withdraw(&ledger, 2, usd(), 60, 99).await;
    withdraw(&ledger, 1, usd(), 40, 99).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(99, &usd()).await.unwrap().minor_units(), 0);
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
                owner: AccountId::new(1),
                amount: money(usd(), 100),
                payer: None,
            },
            NewPosting {
                owner: AccountId::new(99),
                amount: money(usd(), 100).into_debit(),
                payer: None,
            },
        ])
        .build();

    let r1 = ledger.commit_envelope(envelope.clone()).await.unwrap();
    let r2 = ledger.commit_envelope(envelope).await.unwrap();

    assert_eq!(r1.transfer_id, r2.transfer_id);
    // Balance should only be 100, not 200 (second commit was a no-op)
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
}

/// A deposit consumes nothing, so two of the same amount to the same account
/// are byte-identical and the second is a replay. This is the case a reference
/// exists for, and the case that loses money without one.
#[tokio::test]
async fn identical_deposits_need_a_reference_to_both_land() {
    let ledger = setup_ledger().await;
    let plain = || {
        TransferBuilder::new()
            .transfer(99, 1, money(usd(), 100))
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
        ledger.balance(1, &usd()).await.unwrap().minor_units(),
        100,
        "the second deposit was a replay, not a second credit"
    );

    let referenced = |r: &str| {
        TransferBuilder::new()
            .transfer(99, 1, money(usd(), 100))
            .reference(r)
            .build()
            .unwrap()
    };
    let a = ledger.commit(referenced("top-up-1")).await.unwrap();
    let b = ledger.commit(referenced("top-up-2")).await.unwrap();
    assert_ne!(a.transfer_id, b.transfer_id);
    assert_eq!(
        ledger.balance(1, &usd()).await.unwrap().minor_units(),
        300,
        "distinct references make distinct transfers"
    );

    // Repeating a reference is how a retry stays idempotent.
    let replay = ledger.commit(referenced("top-up-2")).await.unwrap();
    assert_eq!(replay.transfer_id, b.transfer_id);
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 300);
}

/// A payment distinguishes itself: the second consumes the change the first
/// created, so it hashes differently with no reference set.
#[tokio::test]
async fn identical_payments_are_distinct_without_a_reference() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 100, 99).await;

    let pay_ten = || {
        TransferBuilder::new()
            .transfer(1, 2, money(usd(), 10))
            .build()
            .unwrap()
    };
    let first = ledger.commit(pay_ten()).await.unwrap();
    let second = ledger.commit(pay_ten()).await.unwrap();

    assert_ne!(first.transfer_id, second.transfer_id);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 20);
}

/// A value date is part of the content address, so two entries that differ only
/// in the day they take effect are two transfers. This is also what lets a
/// backdated deposit repeat without a reference.
#[tokio::test]
async fn value_date_distinguishes_otherwise_identical_transfers() {
    let ledger = setup_ledger().await;
    let dated = |y, m, d| {
        TransferBuilder::new()
            .transfer(99, 1, money(usd(), 100))
            .value_date(ValueDate::new(y, m, d).unwrap())
            .build()
            .unwrap()
    };

    let first = ledger.commit(dated(2026, 11, 20)).await.unwrap();
    let second = ledger.commit(dated(2026, 11, 21)).await.unwrap();
    assert_ne!(first.transfer_id, second.transfer_id);
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 200);

    // The same day twice is still one transfer: the date distinguishes, it does
    // not excuse a caller from a reference.
    let replay = ledger.commit(dated(2026, 11, 20)).await.unwrap();
    assert_eq!(replay.transfer_id, first.transfer_id);
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 200);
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
                    .transfer(99, 1, money(usd(), amount))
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
    deposit(&ledger, 1, usd(), 40, 99).await;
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
                .transfer(99, 1, money(usd(), 100))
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
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
}

// ---------------------------------------------------------------------------
// Overdraft prevention
// ---------------------------------------------------------------------------

#[tokio::test]
async fn overdraft_rejected() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 50, 99).await;
    let transfer = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 100))
        .build()
        .unwrap();
    let result = ledger.commit(transfer).await;

    assert!(result.is_err());
    // Balance unchanged
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 50);
}

// ---------------------------------------------------------------------------
// Reverse: forward compensating transfer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reverse_restores_balances() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    let pay_receipt = pay(&ledger, 1, 2, usd(), 60).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 40);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 60);

    // Reverse the payment
    ledger.reverse(&pay_receipt.transfer_id).await.unwrap();

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 0);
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
        .transfer(99, 1, money(usd(), 100))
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

    deposit(&ledger, 1, usd(), 100, 99).await;
    deposit(&ledger, 1, eur(), 200, 99).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(1, &eur()).await.unwrap().minor_units(), 200);

    pay(&ledger, 1, 2, usd(), 30).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 70);
    assert_eq!(ledger.balance(1, &eur()).await.unwrap().minor_units(), 200);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 30);
}

// ---------------------------------------------------------------------------
// §4.4 FX trade via market account
// ---------------------------------------------------------------------------

/// The same exchange that `fx_trade_with_fees_as_one_transfer` commits through
/// the builder, built by hand instead. It is the one direct `commit_envelope`
/// test for an envelope that spans two assets.
#[tokio::test]
async fn fx_trade_via_market_account() {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));
    register_assets(&ledger).await;

    for (id, policy) in [
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (50, AccountFlags::empty()),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, policy))
            .await
            .unwrap();
    }

    deposit(&ledger, 1, usd(), 100, 99).await;
    deposit(&ledger, 50, eur(), 92, 99).await;

    let a1_usd_postings = ledger
        .store()
        .get_postings_by_account(1, None, PostingScope::Asset(&usd()), PostingFilter::Live)
        .await
        .unwrap();
    let fx_eur_postings = ledger
        .store()
        .get_postings_by_account(50, None, PostingScope::Asset(&eur()), PostingFilter::Live)
        .await
        .unwrap();

    let envelope = EnvelopeBuilder::new()
        .consumes(vec![a1_usd_postings[0].id, fx_eur_postings[0].id])
        .creates(vec![
            NewPosting {
                owner: AccountId::new(50),
                amount: money(usd(), 100),
                payer: Some(AccountId::new(1)),
            },
            NewPosting {
                owner: AccountId::new(1),
                amount: money(eur(), 92),
                payer: Some(AccountId::new(50)),
            },
        ])
        .build();

    ledger.commit_envelope(envelope).await.unwrap();

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(1, &eur()).await.unwrap().minor_units(), 92);
    assert_eq!(ledger.balance(50, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(50, &eur()).await.unwrap().minor_units(), 0);
}

/// A currency exchange is one entry, fees included. Each side pays in the
/// currency that it already holds, so no movement waits on what another
/// movement in the same entry delivers.
#[tokio::test]
async fn fx_trade_with_fees_as_one_transfer() {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));
    register_assets(&ledger).await;

    for (id, policy) in [
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (50, AccountFlags::empty()),
        (51, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, policy))
            .await
            .unwrap();
    }

    deposit(&ledger, 1, usd(), 101, 99).await;
    deposit(&ledger, 50, eur(), 93, 99).await;

    let transfer = TransferBuilder::new()
        .transfer(1, 50, money(usd(), 100))
        .transfer(50, 1, money(eur(), 92))
        .transfer(1, 51, money(usd(), 1))
        .transfer(50, 51, money(eur(), 1))
        .reference("fx-0001")
        .build()
        .unwrap();

    ledger.commit(transfer).await.unwrap();

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(1, &eur()).await.unwrap().minor_units(), 92);
    assert_eq!(ledger.balance(50, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(50, &eur()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(51, &usd()).await.unwrap().minor_units(), 1);
    assert_eq!(ledger.balance(51, &eur()).await.unwrap().minor_units(), 1);
}

// ---------------------------------------------------------------------------
// Account lifecycle: freeze / unfreeze / close
// ---------------------------------------------------------------------------

#[tokio::test]
async fn freeze_blocks_transfers() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    ledger.freeze(1).await.unwrap();

    // Paying from a frozen account should fail
    let transfer = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 50))
        .build()
        .unwrap();
    let result = ledger.commit(transfer).await;
    assert!(result.is_err());
    // Balance unchanged
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
}

#[tokio::test]
async fn unfreeze_re_enables_transfers() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    ledger.freeze(1).await.unwrap();
    ledger.unfreeze(1).await.unwrap();

    // Should work again
    pay(&ledger, 1, 2, usd(), 50).await;
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 50);
}

#[tokio::test]
async fn close_account_with_zero_balance() {
    let ledger = setup_ledger().await;

    // Account 3 has never transacted -- zero balance, no postings
    ledger.close(3).await.unwrap();

    // Closed account rejects deposits
    let transfer = TransferBuilder::new()
        .transfer(99, 3, money(usd(), 100))
        .build()
        .unwrap();
    let result = ledger.commit(transfer).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn close_account_with_balance_rejected() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;

    // Should fail -- account still has active postings
    let result = ledger.close(1).await;
    assert!(result.is_err());
    // Balance unchanged
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
}

/// A payment of the whole balance leaves no change posting. So the account
/// holds nothing live and a close is allowed, because a spent posting does not
/// block one.
#[tokio::test]
async fn close_succeeds_once_postings_are_spent() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    let transfer = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 100))
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap();

    ledger.close(1).await.unwrap();
    assert!(ledger.get_account(1).await.unwrap().is_closed());
}

#[tokio::test]
async fn freeze_closed_account_rejected() {
    let ledger = setup_ledger().await;

    ledger.close(3).await.unwrap();

    let result = ledger.freeze(3).await;
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// Query layer: history, postings, list_accounts, get_account
// ---------------------------------------------------------------------------

#[tokio::test]
async fn history_returns_transfers_for_account() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    pay(&ledger, 1, 2, usd(), 40).await;
    deposit(&ledger, 2, usd(), 50, 99).await;

    let h1 = ledger.history(1).await.unwrap();
    // 1 was in the deposit and the pay
    assert_eq!(h1.len(), 2);

    let h2 = ledger.history(2).await.unwrap();
    // 2 was in the pay and a second deposit
    assert_eq!(h2.len(), 2);
}

#[tokio::test]
async fn postings_returns_all_postings() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;
    pay(&ledger, 1, 2, usd(), 60).await;

    let posts = ledger.postings(1).await.unwrap();
    // Original 100 posting (now consumed) + 40 change posting (active)
    assert_eq!(posts.len(), 2);

    let with_state = ledger.postings_with_state(1).await.unwrap();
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

    deposit(&ledger, 1, usd(), 100, 99).await;
    pay(&ledger, 1, 2, usd(), 60).await;

    let with_state = ledger.postings_with_state(1).await.unwrap();
    let spent: Vec<PostingId> = with_state
        .iter()
        .filter(|(_, s)| *s == PostingState::Spent)
        .map(|(p, _)| p.id)
        .collect();
    assert_eq!(spent.len(), 1);

    let found = ledger.get_postings(&spent).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].owner, AccountId::new(1));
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

    let acc = ledger.get_account(1).await.unwrap();
    assert_eq!(acc.id, AccountId::new(1));
    assert!(acc.forbids_overdraft());
}

#[tokio::test]
async fn get_account_not_found() {
    let ledger = setup_ledger().await;

    let result = ledger.get_account(999).await;
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// Append-only accounts: version history, version conflict, account_versions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn account_history_tracks_versions() {
    let ledger = setup_ledger().await;

    // Version 1: created
    let history = ledger.account_history(1).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].version, 1);

    // Version 2: frozen
    ledger.freeze(1).await.unwrap();
    let history = ledger.account_history(1).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].version, 2);
    assert!(history[1].is_frozen());

    // Version 3: unfrozen
    ledger.unfreeze(1).await.unwrap();
    let history = ledger.account_history(1).await.unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[2].version, 3);
    assert!(!history[2].is_frozen());
}

/// A metadata change is a version like any other, and every earlier version
/// keeps the map it carried. The whole map is replaced and not merged.
#[tokio::test]
async fn set_metadata_appends_a_version_and_keeps_the_old_map() {
    let ledger = setup_ledger().await;

    let mut first = BTreeMap::new();
    first.insert("owner".to_string(), b"alice".to_vec());
    ledger.set_metadata(1, first).await.unwrap();

    let account = ledger.get_account(1).await.unwrap();
    assert_eq!(account.version, 2);
    assert_eq!(
        account.metadata.get("owner").map(Vec::as_slice),
        Some(&b"alice"[..])
    );

    let mut second = BTreeMap::new();
    second.insert("note".to_string(), b"moved".to_vec());
    ledger.set_metadata(1, second).await.unwrap();

    let history = ledger.account_history(1).await.unwrap();
    assert_eq!(history.len(), 3);
    assert!(history[0].metadata.is_empty(), "version 1 carried no map");
    assert_eq!(
        history[1].metadata.get("owner").map(Vec::as_slice),
        Some(&b"alice"[..])
    );
    assert!(
        !history[2].metadata.contains_key("owner"),
        "the map is replaced, not merged"
    );
    assert_eq!(
        history[2].metadata.get("note").map(Vec::as_slice),
        Some(&b"moved"[..])
    );
}

/// A freeze bars a transfer and not a record-keeping change, so a frozen
/// account still takes a metadata change and stays frozen through it.
#[tokio::test]
async fn set_metadata_works_on_a_frozen_account() {
    let ledger = setup_ledger().await;
    ledger.freeze(1).await.unwrap();

    let mut metadata = BTreeMap::new();
    metadata.insert("reason".to_string(), b"under review".to_vec());
    ledger.set_metadata(1, metadata).await.unwrap();

    let account = ledger.get_account(1).await.unwrap();
    assert!(account.is_frozen(), "the freeze survives the change");
    assert_eq!(
        account.metadata.get("reason").map(Vec::as_slice),
        Some(&b"under review"[..])
    );
}

/// `CLOSED` is terminal, so no version follows it.
#[tokio::test]
async fn set_metadata_on_a_closed_account_is_refused() {
    let ledger = setup_ledger().await;
    ledger.close(1).await.unwrap();

    let err = ledger
        .set_metadata(1, BTreeMap::new())
        .await
        .expect_err("a closed account takes no version");
    assert!(
        matches!(err, LedgerError::AccountAlreadyClosed(_)),
        "got {err:?}"
    );
}

/// The metadata of a holding account carries the leg table and the deadline the
/// inflight layer reads back, so a replacement is refused and records nothing.
#[tokio::test]
async fn set_metadata_on_a_holding_account_is_refused() {
    let ledger = setup_ledger().await;
    let hold = make_account(500, AccountFlags::INFLIGHT);
    ledger.create_account(hold).await.unwrap();

    let err = ledger
        .set_metadata(500, BTreeMap::new())
        .await
        .expect_err("a hold keeps the map it was created with");
    assert!(
        matches!(err, LedgerError::InflightMetadataIsFixed(_)),
        "got {err:?}"
    );
    assert_eq!(ledger.get_account(500).await.unwrap().version, 1);
}

#[tokio::test]
async fn store_never_compacts() {
    let ledger = setup_ledger().await;

    // Freeze and unfreeze multiple times
    for _ in 0..5 {
        ledger.freeze(1).await.unwrap();
        ledger.unfreeze(1).await.unwrap();
    }

    // All 11 versions preserved (1 creation + 10 mutations)
    let history = ledger.account_history(1).await.unwrap();
    assert_eq!(history.len(), 11);
    // Versions are monotonically increasing
    for (i, acc) in history.iter().enumerate() {
        assert_eq!(acc.version, (i + 1) as u64);
    }
}

#[tokio::test]
async fn transfer_records_account_snapshots() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 100, 99).await;

    // The envelope should have account_snapshots populated by the resolve step
    let transfers = ledger.history(1).await.unwrap();
    assert_eq!(transfers.len(), 1);
    assert!(!transfers[0].envelope.account_snapshots().is_empty());
}

#[tokio::test]
async fn stale_snapshot_rejected() {
    let ledger = setup_ledger().await;

    // Get current snapshot for 1
    let acc1 = ledger.get_account(1).await.unwrap();
    let stale_snapshot = kuatia_core::account_snapshot_id(&acc1);

    // Freeze 1 -- changes its snapshot hash
    ledger.freeze(1).await.unwrap();

    // Build an envelope with the stale snapshot
    let envelope = EnvelopeBuilder::new()
        .creates(vec![
            NewPosting {
                owner: AccountId::new(1),
                amount: money(usd(), 100),
                payer: None,
            },
            NewPosting {
                owner: AccountId::new(99),
                amount: money(usd(), 100).into_debit(),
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
// Overdraft via debit legs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_unbounded_payer_spends_what_it_holds_and_mints_the_shortfall() {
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

    // Fund account 10 with 50, then pay 100. It covers what it can from the leg
    // it holds and mints a debit leg for only the uncovered 50.
    deposit(&ledger, 10, usd(), 50, 99).await;
    pay(&ledger, 10, 2, usd(), 100).await;

    assert_eq!(net(&ledger.balance(10, &usd()).await.unwrap()), -50);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 100);

    // The funding leg is spent, so the live set nets down rather than carrying
    // both signs. That is the whole difference from minting the whole debit.
    let legs: Vec<(Direction, i128)> = ledger
        .store()
        .get_postings_by_account(10, None, PostingScope::Asset(&usd()), PostingFilter::Live)
        .await
        .unwrap()
        .iter()
        .map(|p| (p.direction(), p.amount.minor_units()))
        .collect();
    assert_eq!(legs, vec![(Direction::Debit, 50)]);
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
        .transfer(10, 2, money(usd(), 100))
        .build()
        .unwrap();
    assert!(ledger.commit(transfer).await.is_err());
    assert_eq!(ledger.balance(10, &usd()).await.unwrap().minor_units(), 0);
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

    pay(&ledger, 10, 2, usd(), 1_000_000).await;
    assert_eq!(net(&ledger.balance(10, &usd()).await.unwrap()), -1_000_000);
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

    deposit(&ledger, 1, usd(), 100, 99).await;

    // Paying USD under a EUR-only book is rejected, balance unchanged.
    let transfer = TransferBuilder::new()
        .book(BookId::new(5))
        .transfer(1, 2, money(usd(), 50))
        .build()
        .unwrap();
    assert!(ledger.commit(transfer).await.is_err());
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
}

#[tokio::test]
async fn transfer_in_missing_named_book_is_rejected() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 100, 99).await;

    let transfer = TransferBuilder::new()
        .book(BookId::new(404))
        .transfer(1, 2, money(usd(), 50))
        .build()
        .unwrap();
    assert!(ledger.commit(transfer).await.is_err());
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
}

// ---------------------------------------------------------------------------
// Content-addressed determinism
// ---------------------------------------------------------------------------

#[tokio::test]
async fn identical_transfers_share_transfer_id() {
    // Two independently-built default-book transfers must hash identically.
    let a = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 10))
        .build()
        .unwrap();
    let b = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 10))
        .build()
        .unwrap();
    assert_eq!(a.book, b.book, "default book must be deterministic");
    assert_eq!(a.book, DEFAULT_BOOK);
}

// ---------------------------------------------------------------------------
// Subaccounts (ADR-0007)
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
    deposit(&ledger, 1, usd(), 100, 99).await;
    deposit(&ledger, sub, usd(), 40, 99).await;

    // balance() reads exactly one subaccount and never rolls up the other.
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(
        ledger.balance(&sub, &usd()).await.unwrap().minor_units(),
        40
    );

    // list_subaccounts spans the base id's subaccounts, sorted.
    let subs = ledger.list_subaccounts(1).await.unwrap();
    assert_eq!(subs, vec![AccountId::new(1), sub]);

    // balances() reports one entry per subaccount, never summed.
    let all = ledger.balances(1, &usd(), None).await.unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        all.iter()
            .find(|b| b.account == AccountId::new(1))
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
    let just_sub = ledger.balances(1, &usd(), Some(7)).await.unwrap();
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

    deposit(&ledger, sub, usd(), 40, 99).await;
    // Move 30 from subaccount (1, 7) to the main account (1, 0).
    pay(&ledger, sub, 1, usd(), 30).await;

    assert_eq!(
        ledger.balance(&sub, &usd()).await.unwrap().minor_units(),
        10
    );
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 30);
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
    let subs = ledger.list_subaccounts(1).await.unwrap();
    assert_eq!(subs, vec![AccountId::new(1)]);
    let all = ledger.balances(1, &usd(), None).await.unwrap();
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
    assert_eq!(
        Amount::try_from((65_000, got)).unwrap().to_string(),
        "650.00 USD Cr"
    );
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
    deposit(&ledger, 1, usd(), 100, 99).await;

    let bal = ledger.balance(1, &usd()).await.unwrap();
    assert_eq!(bal.asset_id(), usd());
    assert_eq!(bal.minor_units(), 100);
    assert_eq!(bal.to_string(), "1.00 USD Cr");
    assert_eq!(
        ledger.balance_exact(1, &usd()).await.unwrap().asset_id(),
        usd()
    );
}

/// The bug the type exists to stop. Two balances from one ledger, in different
/// assets, refuse an addition. They do not give back a number denominated in
/// nothing.
#[tokio::test]
async fn two_assets_from_one_ledger_do_not_add() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 100, 99).await;
    deposit(&ledger, 1, eur(), 50, 99).await;

    let dollars = ledger.balance(1, &usd()).await.unwrap();
    let euros = ledger.balance(1, &eur()).await.unwrap();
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
    deposit(&ledger, 1, usd(), 40, 99).await;

    let err = ledger
        .commit(
            TransferBuilder::new()
                .transfer(1, 2, money(usd(), 100))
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
                .transfer(99, 1, money(unknown, 100))
                .build()
                .unwrap(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LedgerError::AssetNotFound(id) if id == unknown));

    // Nothing landed: the account still holds only what it held before.
    assert!(ledger.balance(1, &usd()).await.unwrap().is_zero());
    assert!(ledger.history(1).await.unwrap().is_empty());
}

/// Every way to name an asset reaches the same read: the shared handle, the
/// registry row and the bare id. Two defects on this branch hid in a form the
/// docs show and nothing compiles, so each form is pinned here.
#[tokio::test]
async fn an_asset_can_be_named_by_handle_row_or_id() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 100, 99).await;

    let handle = ledger.asset_by_id(usd()).await.unwrap();
    let row = Asset::clone(&handle);

    let by_handle = ledger.balance(1, &handle).await.unwrap();
    let by_row = ledger.balance(1, &row).await.unwrap();
    let by_id = ledger.balance(1, usd()).await.unwrap();
    let by_id_ref = ledger.balance(1, &usd()).await.unwrap();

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
    assert_eq!(first.amount("1.50").unwrap().to_string(), "1.50 EUR Cr");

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
/// (ADR-0020). So an account left out makes the total non-zero, and does not
/// quietly shrink it.
#[tokio::test]
async fn conservation_nets_to_zero_across_the_accounts_in_play() {
    let ledger = setup_ledger().await;

    deposit(&ledger, 1, usd(), 1000, 99).await;
    deposit(&ledger, 2, eur(), 500, 99).await;
    pay(&ledger, 1, 2, usd(), 250).await;
    pay(&ledger, 2, 3, usd(), 50).await;

    let involved = [1, 2, 3, 99];
    // Summed as amounts, not as integers: a debit and a credit are opposite,
    // so the balances of every account in play net to nothing on their own.
    for asset in [usd(), eur()] {
        let mut total = ledger.balance_exact(involved[0], asset).await.unwrap();
        for id in &involved[1..] {
            total = total
                .checked_net(&ledger.balance_exact(*id, asset).await.unwrap())
                .unwrap();
        }
        assert!(
            total.is_zero(),
            "{asset:?} did not net to zero, got {total}"
        );
    }

    // The external boundary holds the debit side of the USD deposit.
    assert_eq!(net(&ledger.balance_exact(99, usd()).await.unwrap()), -1000);
}

/// What one account holds, across every registered asset. It leaves out an
/// asset the account has no live posting of.
#[tokio::test]
async fn holdings_lists_every_asset_an_account_holds() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 1000, 99).await;

    let one = ledger.holdings(1).await.unwrap();
    assert_eq!(one.len(), 1, "account 1 holds only USD");
    assert_eq!(one[0].asset_id(), usd());
    assert_eq!(one[0].minor_units(), 1000);

    deposit(&ledger, 1, eur(), 25, 99).await;
    let two = ledger.holdings(1).await.unwrap();
    assert_eq!(two.len(), 2);
    assert_eq!(
        two.iter().map(|a| a.minor_units()).sum::<i128>(),
        1025,
        "both holdings are reported"
    );

    assert!(ledger.holdings(3).await.unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Compaction (ADR-0021)
// ---------------------------------------------------------------------------

/// Live postings of one `(account, asset)`, which is what compaction folds.
async fn live(ledger: &Arc<Ledger>, account: impl Into<AccountId>, asset: AssetId) -> Vec<Posting> {
    let account = account.into();
    ledger
        .store()
        .get_postings_by_account(
            account.id,
            Some(account.sub),
            PostingScope::Asset(&asset),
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
        deposit(&ledger, 1, usd(), amount, 99).await;
    }
    withdraw(&ledger, 1, usd(), 150, 99).await;
    assert_eq!(live(&ledger, 99, usd()).await.len(), 5);

    let before = ledger.balance_exact(99, &usd()).await.unwrap();
    let receipt = ledger.compact(99, usd()).await.unwrap().unwrap();

    let after = live(&ledger, 99, usd()).await;
    assert_eq!(after.len(), 1, "the live set folded into one posting");
    assert_eq!(after[0].amount, before);
    assert_eq!(
        ledger.balance_exact(99, &usd()).await.unwrap(),
        before,
        "compaction moves no money"
    );
    assert_eq!(
        ledger.balance(99, &usd()).await.unwrap(),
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
    deposit(&ledger, 1, usd(), 300, 99).await;
    deposit(&ledger, 2, usd(), 700, 99).await;

    let total = |ledger: Arc<Ledger>| async move {
        let mut sum = ledger.balance_exact(1, &usd()).await.unwrap();
        for id in [2, 99] {
            sum = sum
                .checked_net(&ledger.balance_exact(id, &usd()).await.unwrap())
                .unwrap();
        }
        sum
    };
    assert!(total(Arc::clone(&ledger)).await.is_zero());
    ledger.compact(99, usd()).await.unwrap().unwrap();
    assert!(
        total(Arc::clone(&ledger)).await.is_zero(),
        "a compaction moves no money, so the net across accounts is unchanged"
    );
}

/// Fewer than two live postings has nothing to gain, so no entry is written.
#[tokio::test]
async fn compaction_of_a_short_live_set_is_a_no_op() {
    let ledger = setup_ledger().await;
    assert!(ledger.compact(99, usd()).await.unwrap().is_none());

    deposit(&ledger, 1, usd(), 100, 99).await;
    assert!(ledger.compact(99, usd()).await.unwrap().is_none());
    assert!(ledger.compact(1, usd()).await.unwrap().is_none());
}

/// An account that forbids overdraft holds only credit postings, so its
/// compaction is change-dust consolidation and stays above the floor.
#[tokio::test]
async fn compaction_consolidates_change_dust() {
    let ledger = setup_ledger().await;
    for amount in [100, 200, 300] {
        deposit(&ledger, 1, usd(), amount, 99).await;
    }
    pay(&ledger, 1, 2, usd(), 50).await;
    assert!(live(&ledger, 1, usd()).await.len() > 1);

    let before = ledger.balance_exact(1, &usd()).await.unwrap();
    ledger.compact(1, usd()).await.unwrap().unwrap();

    let after = live(&ledger, 1, usd()).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].amount, before);
    assert!(after[0].amount.direction().is_credit() && !after[0].amount.is_zero());
}

/// A deposit and a withdrawal of the same size leave a boundary account at
/// zero. So the fold creates no posting, and the live set goes empty.
#[tokio::test]
async fn a_zero_net_compaction_empties_the_live_set() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 100, 99).await;
    withdraw(&ledger, 1, usd(), 100, 99).await;

    ledger.compact(99, usd()).await.unwrap().unwrap();
    assert!(live(&ledger, 99, usd()).await.is_empty());
    assert_eq!(
        ledger
            .balance_exact(99, &usd())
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
        deposit(&ledger, 1, usd(), amount, 99).await;
    }
    let first = ledger.compact(99, usd()).await.unwrap().unwrap();
    // The fold left one posting, so the second call has nothing to do; a third
    // deposit then gives it work again.
    assert!(ledger.compact(99, usd()).await.unwrap().is_none());

    deposit(&ledger, 1, usd(), 400, 99).await;
    let second = ledger.compact(99, usd()).await.unwrap().unwrap();
    assert_ne!(first.transfer_id, second.transfer_id);
    assert_eq!(live(&ledger, 99, usd()).await.len(), 1);
}

/// A reversal of a compaction is the same mirror swap as any entry. It spends
/// the netted posting, and gives back one posting per row that folded.
#[tokio::test]
async fn a_compaction_reverses() {
    let ledger = setup_ledger().await;
    for amount in [100, 200, 300] {
        deposit(&ledger, 1, usd(), amount, 99).await;
    }
    let before = ledger.balance_exact(99, &usd()).await.unwrap();
    let receipt = ledger.compact(99, usd()).await.unwrap().unwrap();

    ledger.reverse(&receipt.transfer_id).await.unwrap();
    let restored = live(&ledger, 99, usd()).await;
    assert_eq!(restored.len(), 3, "each folded posting is handed back");
    assert_eq!(ledger.balance_exact(99, &usd()).await.unwrap(), before);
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
        deposit(&ledger, 1, usd(), amount, 99).await;
    }

    let mut counts = vec![live(&ledger, 99, usd()).await.len()];
    while ledger.compact(99, usd()).await.unwrap().is_some() {
        counts.push(live(&ledger, 99, usd()).await.len());
    }
    assert_eq!(counts, vec![5, 4, 3, 2, 1]);
    assert_eq!(net(&ledger.balance_exact(99, &usd()).await.unwrap()), -1500);
}

// ---------------------------------------------------------------------------
// What names an account on the public surface
// ---------------------------------------------------------------------------

/// Every form a caller can hold addresses the same account, so a read never
/// depends on which one the call site had.
#[tokio::test]
async fn every_form_that_names_an_account_reads_the_same_balance() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 100, 99).await;

    let id = AccountId::new(1);
    let row = ledger.get_account(1).await.unwrap();
    let minor = |amount: Amount| amount.minor_units();

    let expected = 100;
    assert_eq!(minor(ledger.balance(1, &usd()).await.unwrap()), expected);
    assert_eq!(
        minor(ledger.balance((1, 0), &usd()).await.unwrap()),
        expected
    );
    assert_eq!(minor(ledger.balance(id, &usd()).await.unwrap()), expected);
    assert_eq!(minor(ledger.balance(&id, &usd()).await.unwrap()), expected);
    assert_eq!(minor(ledger.balance(&row, &usd()).await.unwrap()), expected);
    assert_eq!(
        minor(ledger.balance(id.to_string(), &usd()).await.unwrap()),
        expected
    );
    assert_eq!(
        minor(ledger.balance(id.to_grouped(), &usd()).await.unwrap()),
        expected
    );
    assert_eq!(
        minor(
            ledger
                .balance(id.to_string().as_str(), &usd())
                .await
                .unwrap()
        ),
        expected
    );
}

/// A mistyped code fails the checksum before any store call, so it reports a
/// parse failure and never a missing account.
#[tokio::test]
async fn a_mistyped_account_code_is_rejected_as_a_parse_failure() {
    let ledger = setup_ledger().await;

    assert!(matches!(
        ledger.balance("not-an-account-code", &usd()).await,
        Err(LedgerError::AccountCode(_))
    ));
    assert!(matches!(
        ledger.get_account("not-an-account-code").await,
        Err(LedgerError::AccountCode(_))
    ));
    assert!(matches!(
        ledger.freeze("not-an-account-code").await,
        Err(LedgerError::AccountCode(_))
    ));
}

/// A code names a subaccount as readily as a main account, because both legs
/// are packed into the code.
#[tokio::test]
async fn a_code_names_a_subaccount_too() {
    let ledger = setup_ledger().await;
    let sub = AccountId::with_sub(1, 7);
    ledger
        .store()
        .create_account(Account::debit_must_not_exceed_credit(sub))
        .await
        .unwrap();
    deposit(&ledger, sub, usd(), 40, 99).await;

    assert_eq!(
        ledger
            .balance(sub.to_grouped(), &usd())
            .await
            .unwrap()
            .minor_units(),
        40
    );
    assert_eq!(ledger.get_account(sub.to_string()).await.unwrap().id, sub);
}

/// A balance says where an account stands, and a turnover says how much passed
/// through it. An account that took in 1000 and paid out 1000 stands at zero
/// and is not idle.
#[tokio::test]
async fn the_turnover_counts_the_gross_flow_a_balance_hides() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 1000, 99).await;
    pay(&ledger, 1, 2, usd(), 1000).await;

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);

    let flow = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(flow.credit.minor_units(), 1000);
    assert_eq!(flow.debit.minor_units(), 1000);
}

/// The gross debit of a floored account is the amount it owed, and not the sum
/// of the postings it spent. So the change never shows.
/// A reversal moves value a second time, so both sides record it and neither
/// total falls. ADR-0026 says a turnover never falls, and before ADR-0039 the
/// payer's debit total dropped to nothing when its payment was reversed.
#[tokio::test]
async fn a_reversal_records_flow_and_no_total_falls() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 500, 99).await;
    let paid = pay(&ledger, 1, 2, usd(), 100).await;

    let before = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(before.debit.minor_units(), 100);
    assert_eq!(before.credit.minor_units(), 500);

    ledger.reverse(&paid.transfer_id).await.unwrap();

    // The payer got the 100 back, so its credit rises by exactly that and its
    // debit holds. The change of 400 is not flow: the account never lost it.
    let payer = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(payer.debit.minor_units(), 100, "a turnover must never fall");
    assert_eq!(payer.credit.minor_units(), 600);

    // The payee paid it back, which is a debit facing the credit above.
    let payee = ledger.turnover(2, &usd()).await.unwrap();
    assert_eq!(payee.credit.minor_units(), 100);
    assert_eq!(payee.debit.minor_units(), 100);
}

/// The identity of ADR-0026 holds across a reversal: the two totals point
/// opposite ways, so their sum is the balance.
#[tokio::test]
async fn a_reversed_turnover_and_a_balance_still_sum_to_each_other() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 500, 99).await;
    let paid = pay(&ledger, 1, 2, usd(), 100).await;
    ledger.reverse(&paid.transfer_id).await.unwrap();

    for account in [1, 2] {
        let flow = ledger.turnover(account, &usd()).await.unwrap();
        let balance = ledger.balance(account, &usd()).await.unwrap();
        assert_eq!(
            flow.debit.checked_net(&flow.credit).unwrap(),
            balance,
            "the gross pair of account {account} must sum to its balance"
        );
    }
}

/// A reversal is an entry like any other, so reversing one records flow again
/// rather than cancelling the first reversal.
#[tokio::test]
async fn a_reversal_of_a_reversal_records_flow_again() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 500, 99).await;
    let paid = pay(&ledger, 1, 2, usd(), 100).await;
    let undone = ledger.reverse(&paid.transfer_id).await.unwrap();
    ledger.reverse(&undone.transfer_id).await.unwrap();

    // The payment stands again, so the balances are where the payment left
    // them and every leg of the three entries counted.
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 400);
    let payer = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(payer.debit.minor_units(), 200);
    assert_eq!(payer.credit.minor_units(), 600);
}

/// The two markers do not interfere. A compaction is still no flow, and a
/// reversal after one still is.
#[tokio::test]
async fn a_compaction_before_a_reversal_still_records_nothing_of_its_own() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 200, 99).await;
    deposit(&ledger, 1, usd(), 300, 99).await;
    ledger.compact(1, &usd()).await.unwrap();
    let paid = pay(&ledger, 1, 2, usd(), 100).await;
    ledger.reverse(&paid.transfer_id).await.unwrap();

    let payer = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(payer.credit.minor_units(), 600, "500 in, then 100 back");
    assert_eq!(payer.debit.minor_units(), 100);
}

#[tokio::test]
async fn a_floored_payer_counts_what_it_owed_and_not_what_it_spent() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 100, 99).await;
    pay(&ledger, 1, 2, usd(), 30).await;

    // One posting of 100 was consumed and 70 came back as change, so the
    // mechanical figures would be 100 and 70.
    let flow = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(flow.debit.minor_units(), 30);
    assert_eq!(flow.credit.minor_units(), 100);

    // The payee sees the same 30 facing it, which is what makes the two totals
    // agree across the ledger.
    let payee = ledger.turnover(2, &usd()).await.unwrap();
    assert_eq!(payee.credit.minor_units(), 30);
    assert_eq!(payee.debit.minor_units(), 0);
}

/// A compaction folds a live set and moves no money, so it records no flow.
/// Counting its legs would read as traffic the account never transacted.
#[tokio::test]
async fn a_compaction_records_no_turnover() {
    let ledger = setup_ledger().await;
    for amount in [100, 200, 300] {
        deposit(&ledger, 1, usd(), amount, 99).await;
    }
    let before = ledger.turnover(99, &usd()).await.unwrap();

    ledger.compact(99, usd()).await.unwrap().unwrap();

    let after = ledger.turnover(99, &usd()).await.unwrap();
    assert_eq!(after.debit, before.debit);
    assert_eq!(after.credit, before.credit);
    assert_eq!(after.debit.minor_units(), 600);
}

/// A turnover never falls. A cache point snapshots it, and the tail adds to
/// that snapshot rather than recomputing from zero.
#[tokio::test]
async fn the_turnover_is_monotonic_across_a_cache_point() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 400, 99).await;
    let first = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(first.credit.minor_units(), 400);

    ledger
        .projection()
        .append_cache_point(1, usd())
        .await
        .unwrap();

    pay(&ledger, 1, 2, usd(), 400).await;
    let second = ledger.turnover(1, &usd()).await.unwrap();
    assert_eq!(second.credit.minor_units(), 400);
    assert_eq!(second.debit.minor_units(), 400);
    assert!(second.credit.minor_units() >= first.credit.minor_units());
    assert!(second.debit.minor_units() >= first.debit.minor_units());
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
}

/// The default is debit normal. So a boundary account that mints its debits
/// states a positive figure on its own side, where the signed balance reads
/// negative.
#[tokio::test]
async fn a_debit_normal_account_states_its_debit_balance_as_a_positive_figure() {
    let ledger = setup_ledger().await;
    deposit(&ledger, 1, usd(), 500, 99).await;

    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -500);
    assert_eq!(
        ledger
            .balance_in_normal_side(99, &usd())
            .await
            .unwrap()
            .minor_units(),
        500
    );
}

/// A credit-normal account is already net credited, so the two reads agree.
#[tokio::test]
async fn a_credit_normal_account_reads_the_same_on_both_surfaces() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    ledger
        .create_account(Account::credit_normal(AccountId::new(1)))
        .await
        .unwrap();
    for id in [99] {
        ledger
            .store()
            .create_account(make_account(id, AccountFlags::empty()))
            .await
            .unwrap();
    }

    ledger
        .transfer(99, 1, money(usd(), 500), "fund-a-liability")
        .await
        .unwrap();

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 500);
    assert_eq!(
        ledger
            .balance_in_normal_side(1, &usd())
            .await
            .unwrap()
            .minor_units(),
        500
    );
    // The same account read as debit normal would report the contra figure, so
    // the flag is what tells the two apart and nothing else does.
    assert_eq!(
        ledger
            .balance_in_normal_side(99, &usd())
            .await
            .unwrap()
            .minor_units(),
        500
    );
}

/// The flag bounds nothing, so it goes beside either constraint and beside
/// neither.
#[tokio::test]
async fn the_normal_side_conflicts_with_no_balance_constraint() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (
            1,
            AccountFlags::CREDIT_NORMAL | AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT,
        ),
        (
            2,
            AccountFlags::CREDIT_NORMAL | AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT,
        ),
        (3, AccountFlags::CREDIT_NORMAL),
    ] {
        ledger
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    // Both bounds together are still refused, with or without the flag.
    let refused = ledger
        .create_account(make_account(
            4,
            AccountFlags::CREDIT_NORMAL
                | AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT
                | AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT,
        ))
        .await;
    assert!(matches!(
        refused,
        Err(LedgerError::ConflictingBalanceConstraints(account)) if account == AccountId::new(4)
    ));
}

#[tokio::test]
async fn credit_must_not_exceed_debit_rejects_a_credit_that_would_hold_value() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (10, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    // It holds no debit leg, so there is no issuance for the credit to cancel.
    let refused = ledger
        .transfer(99, 10, money(usd(), 100), "fund-the-ceiling")
        .await;
    assert!(
        matches!(refused, Err(LedgerError::Selection(_))),
        "expected a selection failure, got {refused:?}"
    );
    assert_eq!(ledger.balance(10, &usd()).await.unwrap().minor_units(), 0);

    // It is a ceiling and not a freeze: a debit takes the balance away from it.
    ledger
        .transfer(10, 2, money(usd(), 100), "spend-from-the-ceiling")
        .await
        .unwrap();
    assert_eq!(net(&ledger.balance(10, &usd()).await.unwrap()), -100);

    // And a credit back up to zero is allowed: it consumes the debit leg the
    // account issued above, which is how a withdrawal reaches the boundary.
    ledger
        .transfer(2, 10, money(usd(), 100), "return-to-zero")
        .await
        .unwrap();
    assert_eq!(ledger.balance(10, &usd()).await.unwrap().minor_units(), 0);
}

#[tokio::test]
async fn an_account_cannot_carry_both_balance_constraints() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    let both =
        AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT | AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT;
    let refused = ledger.create_account(make_account(10, both)).await;
    assert!(matches!(
        refused,
        Err(LedgerError::ConflictingBalanceConstraints(id)) if id == AccountId::new(10)
    ));
    // Nothing was created, so the id is still free.
    ledger
        .create_account(make_account(10, AccountFlags::empty()))
        .await
        .unwrap();
}

#[tokio::test]
async fn the_one_shot_transfer_carries_its_reference_so_two_identical_calls_both_land() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for id in [10, 99] {
        ledger
            .store()
            .create_account(make_account(id, AccountFlags::empty()))
            .await
            .unwrap();
    }

    let first = ledger
        .transfer(99, 10, money(usd(), 100), "funding-1")
        .await
        .unwrap();
    let second = ledger
        .transfer(99, 10, money(usd(), 100), "funding-2")
        .await
        .unwrap();
    assert_ne!(first.transfer_id, second.transfer_id);
    assert_eq!(ledger.balance(10, &usd()).await.unwrap().minor_units(), 200);

    // The same reference is the retry, and it collapses onto the transfer it
    // already committed rather than funding twice.
    let replay = ledger
        .transfer(99, 10, money(usd(), 100), "funding-1")
        .await
        .unwrap();
    assert_eq!(replay.transfer_id, first.transfer_id);
    assert_eq!(ledger.balance(10, &usd()).await.unwrap().minor_units(), 200);
}

#[tokio::test]
async fn a_transfer_of_a_non_positive_amount_is_refused_before_it_commits() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for id in [10, 99] {
        ledger
            .store()
            .create_account(make_account(id, AccountFlags::empty()))
            .await
            .unwrap();
    }

    let zero = ledger.transfer(99, 10, money(usd(), 0), "bad-amount").await;
    assert!(matches!(zero, Err(LedgerError::NonPositiveAmount(_))));

    // A debit amount names no movement either. A negative one never reaches
    // the ledger at all, because no conversion builds one.
    let debit = ledger
        .transfer(99, 10, money(usd(), 100).into_debit(), "bad-amount")
        .await;
    assert!(matches!(debit, Err(LedgerError::NonPositiveAmount(_))));
}

#[tokio::test]
async fn an_unfloored_debit_consumes_nothing_and_creates_a_balanced_pair() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for id in [10, 99] {
        ledger
            .store()
            .create_account(make_account(id, AccountFlags::empty()))
            .await
            .unwrap();
    }

    let transfer = TransferBuilder::new()
        .transfer(99, 10, money(usd(), 100))
        .reference("funding")
        .build()
        .unwrap();
    let envelope = ledger.resolve(&transfer).await.unwrap();
    assert!(envelope.consumes().is_empty());
    let created: i128 = envelope
        .creates()
        .iter()
        .map(|p| kuatia_core::internals::signed(&p.amount).minor_units())
        .sum();
    assert_eq!(created, 0);
    assert_eq!(envelope.creates().len(), 2);
    // The pair is one debit leg against one credit leg, which is what nets to
    // zero here.
    let mut sides: Vec<Direction> = envelope
        .creates()
        .iter()
        .map(|p| p.amount.direction())
        .collect();
    sides.sort_by_key(|s| s.is_credit());
    assert_eq!(sides, vec![Direction::Debit, Direction::Credit]);
}

// ---------------------------------------------------------------------------
// The ceiling absorbs a withdrawal
// ---------------------------------------------------------------------------

/// The case the leg rule exists for. A withdrawal credits the boundary account,
/// so a rule stated against the net of an entry would refuse every one of them.
/// Stated against the leg, the boundary consumes the debit leg it issued and
/// returns the remainder, which moves its balance towards zero and never past.
#[tokio::test]
async fn a_boundary_account_absorbs_a_withdrawal_by_spending_its_issuance() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (99, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT),
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    // Value enters: the boundary issues 1000 as one debit leg.
    deposit(&ledger, 1, usd(), 1000, 99).await;
    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -1000);

    // Value leaves: 200 goes back out through the boundary.
    pay(&ledger, 1, 99, usd(), 200).await;

    assert_eq!(
        net(&ledger.balance(99, &usd()).await.unwrap()),
        -800,
        "the issuance shrinks towards zero"
    );
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 800);

    let legs: Vec<(Direction, i128)> = ledger
        .store()
        .get_postings_by_account(99, None, PostingScope::Asset(&usd()), PostingFilter::Live)
        .await
        .unwrap()
        .iter()
        .map(|p| (p.direction(), p.amount.minor_units()))
        .collect();
    assert_eq!(
        legs,
        vec![(Direction::Debit, 800)],
        "a ceiling account holds debit legs only"
    );
}

/// It cannot absorb more than it issued, because there is no further debit leg
/// to consume. That is the ceiling, and no balance read states it.
#[tokio::test]
async fn a_boundary_account_refuses_a_withdrawal_past_what_it_issued() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (99, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT),
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (50, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    deposit(&ledger, 1, usd(), 1000, 99).await;
    // Account 1 is funded past what the boundary issued, from a system account.
    deposit(&ledger, 1, usd(), 500, 50).await;

    let refused = ledger
        .transfer(1, 99, money(usd(), 1200), "over-withdraw")
        .await;
    let Err(LedgerError::Selection(shortfall)) = refused else {
        panic!("expected a selection failure, got {refused:?}");
    };
    assert_eq!(shortfall.available.minor_units(), 1000);
    assert_eq!(shortfall.requested.minor_units(), 1200);

    assert_eq!(
        net(&ledger.balance(99, &usd()).await.unwrap()),
        -1000,
        "nothing was applied"
    );
}

/// A balance says where the boundary stands and the turnover says how much
/// passed through it. The withdrawal above is 200 of credit turnover, and the
/// debit leg it returns as change is not a second issuance.
#[tokio::test]
async fn a_boundary_account_counts_a_withdrawal_as_credit_turnover() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (99, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT),
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    deposit(&ledger, 1, usd(), 1000, 99).await;
    pay(&ledger, 1, 99, usd(), 200).await;

    let totals = ledger.turnover(99, &usd()).await.unwrap();
    assert_eq!(totals.debit.minor_units(), 1000, "it issued 1000");
    assert_eq!(totals.credit.minor_units(), 200, "and took 200 back");
}

/// One entry that both credits and debits a boundary account. The change leg
/// and the issued leg are both created debit legs with the same owner, so only
/// the change marker tells them apart and only then does the turnover hold.
#[tokio::test]
async fn a_boundary_account_credited_and_debited_in_one_entry_keeps_its_turnover() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (99, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT),
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    deposit(&ledger, 1, usd(), 1000, 99).await;

    // 200 leaves through the boundary and 300 enters through it, in one entry.
    let transfer = TransferBuilder::new()
        .transfer(1, 99, money(usd(), 200))
        .transfer(99, 2, money(usd(), 300))
        .reference("both-ways")
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap();

    assert_eq!(
        net(&ledger.balance(99, &usd()).await.unwrap()),
        -1100,
        "-1000 takes back 200 and issues 300"
    );

    let totals = ledger.turnover(99, &usd()).await.unwrap();
    assert_eq!(totals.debit.minor_units(), 1300, "1000 then 300 issued");
    assert_eq!(totals.credit.minor_units(), 200, "200 came back");
}

// ---------------------------------------------------------------------------
// The directed amount, end to end
// ---------------------------------------------------------------------------

/// The acceptance check for a directed amount: for every `(account, asset)` the
/// two gross totals point opposite ways, so their sum is the balance. That one
/// assertion ties the directed turnover, the cached balance and the
/// authoritative live-posting sum together, and a direction flipped anywhere in
/// the fold breaks it.
///
/// The fixture is deliberately mixed: value entering through a boundary
/// account, a payment, a partial spend that returns change, a withdrawal that
/// shrinks the boundary's issuance, and a compaction that moves no money.
#[tokio::test]
async fn a_turnover_and_a_balance_sum_to_each_other() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (99, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT),
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (50, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    deposit(&ledger, 1, usd(), 1000, 99).await;
    pay(&ledger, 1, 2, usd(), 400).await;
    pay(&ledger, 2, 1, usd(), 150).await;
    pay(&ledger, 1, 99, usd(), 200).await;
    deposit(&ledger, 2, usd(), 75, 50).await;
    ledger.compact(1, usd()).await.unwrap();

    for id in [99i64, 1, 2, 50] {
        let turnover = ledger.turnover(id, &usd()).await.unwrap();
        let balance = ledger.balance(id, &usd()).await.unwrap();
        let exact = ledger.balance_exact(id, &usd()).await.unwrap();

        assert_eq!(balance, exact, "account {id}: cached and exact disagree");
        assert_eq!(
            turnover
                .credit
                .checked_net(&turnover.debit)
                .expect("one asset"),
            balance,
            "account {id}: the gross pair must sum to the balance, got {} and {}",
            turnover.debit,
            turnover.credit
        );
        assert_eq!(turnover.debit.direction(), Direction::Debit);
        assert_eq!(turnover.credit.direction(), Direction::Credit);
    }

    // And the boundary stands where a boundary should: it issued 1000 and took
    // 200 back, so it owes 800 and its balance is a debit.
    let boundary = ledger.balance(99, &usd()).await.unwrap();
    assert_eq!(boundary.direction(), Direction::Debit);
    assert_eq!(boundary.minor_units(), 800);
}

/// The audit walk over the same mixed fixture. It is the one check that
/// exercises the stored envelope round trip, the recomputed content address and
/// the cache-point fold in a single pass, so it is where a direction lost in
/// storage would surface.
#[tokio::test]
async fn the_audit_walk_reports_nothing_over_a_mixed_history() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    for (id, flags) in [
        (99, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT),
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }

    deposit(&ledger, 1, usd(), 1000, 99).await;
    pay(&ledger, 1, 2, usd(), 400).await;
    pay(&ledger, 1, 99, usd(), 200).await;
    ledger.compact(1, usd()).await.unwrap();
    // A balance read bootstraps a cache point, so the walk has one to check.
    let _ = ledger.balance(1, &usd()).await.unwrap();

    let report = ledger.verify().await.unwrap();
    assert!(
        report.findings.is_empty(),
        "the walk reported {:?}",
        report.findings
    );
}

/// The content address of an entry whose selection ran against a narrowed store
/// read, pinned as a literal.
///
/// Nothing else pins a transfer id that a store read produced. The golden
/// vector in `kuatia-core` hashes an envelope built by hand, so it cannot see a
/// change in which legs selection consumed. This fixture puts the prefix
/// boundary inside a group of equal legs, which is the one place the order of
/// the read decides the id: three legs of 50 and a net of 60 take two of the
/// three, and which two depends on the posting-id tie-break alone.
///
/// The literal is the id the commit before this read produced, taken from a
/// control run on that commit. It is not a value this test adopted from its own
/// output.
#[tokio::test]
async fn the_transfer_id_of_a_selection_over_equal_legs_is_fixed() {
    let ledger = setup_ledger().await;
    for i in 0..3 {
        // A distinct reference per entry. Three identical deposits are one
        // content address, so the second and the third would be idempotent
        // replays that apply nothing.
        let funding = TransferBuilder::new()
            .transfer(99, 1, money(usd(), 50))
            .reference(format!("pinned-funding-{i}"))
            .build()
            .unwrap();
        ledger.commit(funding).await.unwrap();
    }

    let transfer = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 60))
        .reference("pinned-selection")
        .build()
        .unwrap();
    let envelope = ledger.resolve(&transfer).await.unwrap();

    assert_eq!(
        envelope.consumes().len(),
        2,
        "two of the three equal legs cover the net, so the prefix cuts the group"
    );
    assert_eq!(
        format!("{:?}", envelope_id(&envelope)),
        "TransferId(78d7321d11f1f775d2944d9a5b4986f247c5e029cdb066c22d6ec510992d1fc4)"
    );
}
