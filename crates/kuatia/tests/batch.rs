//! The two multi-transfer verbs: `Ledger::commit_all`, which applies several
//! transfers as one atomic unit in order, and `Ledger::commit_each`, which
//! applies them independently and reports one outcome each.
//!
//! The case `commit_all` exists for is a transfer that funds an account and a
//! later transfer that spends from it. One transfer cannot express it, because
//! its movements are simultaneous and a consumed posting must already be
//! committed. The case `commit_each` exists for is the opposite shape: the
//! transfers have nothing to do with each other, so one refusal must not cost
//! the rest.

#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::sync::Arc;

use kuatia::error::LedgerError;
use kuatia::ledger::{Ledger, MAX_BATCH_TRANSFERS};
use kuatia::mem_store::InMemoryStore;
use kuatia_core::*;

/// A balance as a signed figure, so a net debit reads negative.
/// [`Amount::minor_units`] is a magnitude now, so a fixture that means "net
/// debit 50" has to say which way it points, and this is where it says it.
fn net(amount: &Amount) -> i128 {
    kuatia_core::internals::signed(amount).minor_units()
}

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
    assert_eq!(net(&ledger.balance(99, &usd()).await.unwrap()), -100);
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

// ---------------------------------------------------------------------------
// `Ledger::commit_each`: independent transfers, one outcome each
// ---------------------------------------------------------------------------

/// The contrast with `a_refused_leg_discards_the_whole_batch`. The same refusal
/// in the middle leaves the transfers around it committed, and the report names
/// the one that failed.
#[tokio::test]
async fn a_refused_transfer_leaves_the_others_committed() {
    let ledger = setup().await;

    let outcomes = ledger
        .commit_each(&[
            transfer(99, 1, 100, "first"),
            transfer(2, 3, 100, "overspend"),
            transfer(99, 3, 40, "third"),
        ])
        .await;

    assert_eq!(outcomes.len(), 3);
    assert!(outcomes[0].is_ok(), "got {:?}", outcomes[0]);
    assert!(
        matches!(
            outcomes[1],
            Err(LedgerError::Selection(InsufficientFunds { .. }))
        ),
        "expected InsufficientFunds, got {:?}",
        outcomes[1]
    );
    assert!(outcomes[2].is_ok(), "got {:?}", outcomes[2]);

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(3, &usd()).await.unwrap().minor_units(), 40);
}

/// Every transfer commits, and each one keeps its own content address.
#[tokio::test]
async fn every_transfer_of_a_report_can_commit() {
    let ledger = setup().await;

    let outcomes = ledger
        .commit_each(&[transfer(99, 1, 100, "one"), transfer(99, 2, 40, "two")])
        .await;

    let receipts: Vec<Receipt> = outcomes
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .expect("both transfers commit");
    assert_ne!(receipts[0].transfer_id, receipts[1].transfer_id);
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 40);
}

/// A repeated transfer reports a receipt twice and moves value once. Each
/// commit is idempotent on its own content address, so the second one finds the
/// stored record. There is no partial-replay case to report, because no
/// transfer here shares a transaction with another.
#[tokio::test]
async fn a_repeated_transfer_reports_twice_and_moves_once() {
    let ledger = setup().await;

    let legs = [transfer(99, 1, 100, "same"), transfer(99, 1, 100, "same")];
    let outcomes = ledger.commit_each(&legs).await;

    let receipts: Vec<Receipt> = outcomes
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .expect("a replay is a receipt and not an error");
    assert_eq!(receipts[0].transfer_id, receipts[1].transfer_id);
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 100);
}

/// An empty slice commits nothing and reports nothing. `commit_all` refuses one
/// as `EmptyBatch`, because an atomic unit of no transfers names no state. An
/// independent report of no transfers is simply empty.
#[tokio::test]
async fn an_empty_report_is_not_an_error() {
    let ledger = setup().await;

    assert!(ledger.commit_each(&[]).await.is_empty());
}

/// A transfer can spend what an earlier one delivered, as in a batch, but for a
/// different reason. The funding is committed by the time the payment resolves,
/// so the payment consumes a real posting and no overlay is involved.
#[tokio::test]
async fn a_transfer_spends_what_an_earlier_one_committed() {
    let ledger = setup().await;

    let outcomes = ledger
        .commit_each(&[
            transfer(99, 1, 100, "funding"),
            transfer(1, 2, 100, "payment"),
        ])
        .await;

    assert!(outcomes.iter().all(Result::is_ok), "got {outcomes:?}");
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 0);
    assert_eq!(ledger.balance(2, &usd()).await.unwrap().minor_units(), 100);
}

/// No cap applies, because each transfer is its own transaction. A slice longer
/// than the batch cap is a report of that length and not a `BatchTooLarge`.
#[tokio::test]
async fn a_report_is_not_capped_by_the_batch_limit() {
    let ledger = setup().await;

    let legs: Vec<Transfer> = (0..MAX_BATCH_TRANSFERS + 1)
        .map(|i| transfer(99, 1, 1, &format!("leg-{i}")))
        .collect();
    let outcomes = ledger.commit_each(&legs).await;

    assert_eq!(outcomes.len(), MAX_BATCH_TRANSFERS + 1);
    assert!(outcomes.iter().all(Result::is_ok), "every leg mints");
    assert_eq!(
        ledger.balance(1, &usd()).await.unwrap().minor_units(),
        MAX_BATCH_TRANSFERS as i128 + 1
    );
}
