#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::sync::Arc;

use kuatia::error::LedgerError;
use kuatia::ledger::Ledger;
use kuatia::mem_store::InMemoryStore;
use kuatia::workflow::run_transfers;
use kuatia_core::*;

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

fn make_account(id: i64, flags: AccountFlags) -> Account {
    Account {
        id: AccountId::new(id),
        version: 1,
        flags,
        book: BookId(0),
        metadata: BTreeMap::new(),
    }
}

async fn setup_ledger() -> Arc<Ledger> {
    let store = InMemoryStore::new();
    let ledger = Arc::new(Ledger::new(store));

    for (id, policy) in [
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (3, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(make_account(id, policy))
            .await
            .unwrap();
    }
    ledger
        .create_asset(Asset::new(usd(), "USD", "$", 2))
        .await
        .unwrap();

    ledger
}

fn deposit(to: impl Into<AccountId>, amount: i64) -> Transfer {
    TransferBuilder::new()
        .transfer(99, to, money(usd(), amount))
        .build()
        .unwrap()
}

fn pay(from: impl Into<AccountId>, to: impl Into<AccountId>, amount: i64) -> Transfer {
    TransferBuilder::new()
        .transfer(from, to, money(usd(), amount))
        .build()
        .unwrap()
}

/// A two-movement workflow (deposit then pay) commits both legs in order.
#[tokio::test]
async fn workflow_happy_path() {
    let ledger = setup_ledger().await;

    let receipts = run_transfers(&ledger, &[deposit(1, 100), pay(1, 2, 60)])
        .await
        .unwrap();
    assert_eq!(receipts.len(), 2);

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 40);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 60);
    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -100);
}

/// The second movement overspends and fails. The first one, the deposit, is
/// reversed LIFO, so the net effect is zero. The typed `InsufficientFunds`
/// reaches the caller.
#[tokio::test]
async fn workflow_compensation_on_failure() {
    let ledger = setup_ledger().await;

    let err = run_transfers(&ledger, &[deposit(1, 50), pay(1, 2, 100)])
        .await
        .unwrap_err();

    assert!(
        matches!(err, LedgerError::Selection(InsufficientFunds { .. })),
        "expected typed InsufficientFunds, got {err:?}"
    );
    // The deposit was compensated (reversed); the net effect is zero.
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(99, &usd()).await.unwrap().minor_units(), 0);
}

/// A three-movement workflow commits all legs and settles the chain.
#[tokio::test]
async fn workflow_three_steps_happy() {
    let ledger = setup_ledger().await;

    let receipts = run_transfers(&ledger, &[deposit(1, 100), pay(1, 2, 60), pay(2, 3, 30)])
        .await
        .unwrap();
    assert_eq!(receipts.len(), 3);

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 40);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 30);
    assert_eq!(ledger.balance(3, &usd()).await.unwrap().minor_units(), 30);
}
