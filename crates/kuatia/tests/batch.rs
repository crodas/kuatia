//! `Ledger::commit_all`: several transfers as one atomic unit, applied in order.
//!
//! The case these tests exist for is a transfer that funds an account and a
//! later transfer that spends from it. One transfer cannot express it, because
//! its movements are simultaneous and a consumed posting must already be
//! committed.

#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::sync::Arc;

use kuatia::error::LedgerError;
use kuatia::ledger::{Ledger, MAX_BATCH_TRANSFERS};
use kuatia::mem_store::InMemoryStore;
use kuatia_core::*;

fn money<V>(asset: AssetId, value: V) -> Amount
where
    Amount: From<(V, Arc<Asset>)>,
{
    Amount::from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
}

fn usd() -> AssetId {
    AssetId::new(1)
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

/// Accounts 1, 2 and 3 forbid overdraft and hold nothing. Account 99 is the
/// boundary of the ledger, so it permits overdraft and mints its own offset.
async fn setup() -> Arc<Ledger> {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    for (id, flags) in [
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (3, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, flags))
            .await
            .unwrap();
    }
    ledger
        .create_asset(Asset::new(usd(), "USD", "$", 2))
        .await
        .unwrap();
    ledger
}

fn transfer(from: i64, to: i64, amount: i64, reference: &str) -> Transfer {
    TransferBuilder::new()
        .transfer(from, to, money(usd(), amount))
        .reference(reference)
        .build()
        .unwrap()
}

/// The reason a batch exists. Account 1 forbids overdraft and holds nothing,
/// so it can only pay out of what the funding transfer delivers. The same two
/// transfers as one compound entry cannot do it, which the test below asserts.
#[tokio::test]
async fn a_batch_funds_an_account_and_spends_from_it() {
    let ledger = setup().await;

    let receipts = ledger
        .commit_all(&[
            transfer(99, 1, 100, "funding"),
            transfer(1, 2, 100, "payment"),
        ])
        .await
        .unwrap();

    assert_eq!(receipts.len(), 2);
    assert_ne!(
        receipts[0].transfer_id, receipts[1].transfer_id,
        "each leg keeps its own content address"
    );
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(
        ledger.balance(99, &usd()).await.unwrap().minor_units(),
        -100
    );
}

/// The same two movements in one transfer are simultaneous, so the payment has
/// nothing committed to draw on. This is the difference the batch closes.
#[tokio::test]
async fn one_transfer_cannot_spend_what_it_funds() {
    let ledger = setup().await;

    let compound = TransferBuilder::new()
        .transfer(99, 1, money(usd(), 100))
        .transfer(1, 2, money(usd(), 100))
        .reference("compound")
        .build()
        .unwrap();

    let err = ledger.commit(compound).await.unwrap_err();
    assert!(
        matches!(err, LedgerError::Selection(InsufficientFunds { .. })),
        "expected InsufficientFunds, got {err:?}"
    );
}

/// Three legs chain through two accounts that each forbid overdraft.
#[tokio::test]
async fn a_batch_chains_through_several_accounts() {
    let ledger = setup().await;

    ledger
        .commit_all(&[
            transfer(99, 1, 100, "funding"),
            transfer(1, 2, 60, "first hop"),
            transfer(2, 3, 25, "second hop"),
        ])
        .await
        .unwrap();

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 40);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 35);
    assert_eq!(ledger.balance(3, &usd()).await.unwrap().minor_units(), 25);
}

/// A refused leg discards the whole batch. Nothing the earlier legs did
/// survives, which is what `run_transfers` cannot promise.
#[tokio::test]
async fn a_refused_leg_discards_the_whole_batch() {
    let ledger = setup().await;

    let err = ledger
        .commit_all(&[
            transfer(99, 1, 50, "funding"),
            transfer(1, 2, 100, "overspend"),
        ])
        .await
        .unwrap_err();

    match err {
        LedgerError::BatchRejected { index, source } => {
            assert_eq!(index, 1);
            assert!(
                matches!(*source, LedgerError::Selection(InsufficientFunds { .. })),
                "expected InsufficientFunds, got {source:?}"
            );
        }
        other => panic!("expected BatchRejected, got {other:?}"),
    }

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(99, &usd()).await.unwrap().minor_units(), 0);
}

/// A leg that breaches the floor part way through the batch is refused, even
/// when a later leg would put the account back above it. Every leg is its own
/// journal entry, so the batch is read in order and not netted.
#[tokio::test]
async fn a_floor_breach_in_the_middle_is_refused() {
    let ledger = setup().await;

    let err = ledger
        .commit_all(&[
            transfer(1, 2, 100, "spend before funding"),
            transfer(99, 1, 100, "funding too late"),
        ])
        .await
        .unwrap_err();

    assert!(
        matches!(err, LedgerError::BatchRejected { index: 0, .. }),
        "expected the first leg to be refused, got {err:?}"
    );
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 0);
}

/// Each transfer of a batch keeps its own id, so it reverses on its own.
#[tokio::test]
async fn one_leg_of_a_batch_reverses_alone() {
    let ledger = setup().await;

    let receipts = ledger
        .commit_all(&[transfer(99, 1, 100, "funding"), transfer(1, 2, 30, "fee")])
        .await
        .unwrap();

    ledger.reverse(&receipts[1].transfer_id).await.unwrap();

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 0);
}

#[tokio::test]
async fn an_empty_batch_is_an_error() {
    let ledger = setup().await;
    assert!(matches!(
        ledger.commit_all(&[]).await.unwrap_err(),
        LedgerError::EmptyBatch
    ));
}

#[tokio::test]
async fn a_batch_over_the_cap_is_an_error() {
    let ledger = setup().await;
    let transfers: Vec<Transfer> = (0..=MAX_BATCH_TRANSFERS)
        .map(|n| transfer(99, 1, 1, &format!("leg {n}")))
        .collect();

    match ledger.commit_all(&transfers).await.unwrap_err() {
        LedgerError::BatchTooLarge { len, max } => {
            assert_eq!(len, MAX_BATCH_TRANSFERS + 1);
            assert_eq!(max, MAX_BATCH_TRANSFERS);
        }
        other => panic!("expected BatchTooLarge, got {other:?}"),
    }
}

/// A batch where one transfer is already committed on its own names no single
/// state to reach, so it is refused and moves nothing.
#[tokio::test]
async fn a_partly_committed_batch_is_refused() {
    let ledger = setup().await;

    let funding = transfer(99, 1, 100, "funding");
    ledger.commit(funding.clone()).await.unwrap();

    let err = ledger
        .commit_all(&[funding, transfer(99, 2, 40, "other")])
        .await
        .unwrap_err();

    match err {
        LedgerError::BatchPartialReplay { already } => assert_eq!(already, vec![0]),
        other => panic!("expected BatchPartialReplay, got {other:?}"),
    }
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 0);
}

/// A batch of transfers that all mint their own offset replays cleanly. No leg
/// selects a posting, so each one resolves to the same content address and the
/// store reports the whole batch as already committed.
#[tokio::test]
async fn a_replayed_batch_of_deposits_moves_no_value() {
    let ledger = setup().await;

    let legs = [transfer(99, 1, 100, "first"), transfer(99, 2, 40, "second")];
    let first = ledger.commit_all(&legs).await.unwrap();
    let second = ledger.commit_all(&legs).await.unwrap();

    assert_eq!(first, second);
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 40);
}
