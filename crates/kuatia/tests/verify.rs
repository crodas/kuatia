//! The audit walk (ADR-0031): the five checks, each against a ledger that
//! breaks exactly the claim it tests.
//!
//! Every fault here is planted through the store, behind the ledger's back,
//! because the commit path refuses to produce one. That is the point: the walk
//! exists for the row that was edited in the database after it was written.

#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::sync::Arc;

use kuatia::ledger::{Finding, Ledger};
use kuatia::mem_store::InMemoryStore;
use kuatia::store::{BalanceCachePoint, PostingScope, TransferRecord};
use kuatia_core::*;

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

/// Accounts 1 and 2 forbid overdraft; 99 is the boundary and mints its offset.
async fn setup() -> Arc<Ledger> {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    for (id, flags) in [
        (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        (99, AccountFlags::empty()),
    ] {
        ledger
            .store()
            .create_account(Account {
                id: AccountId::new(id),
                version: 1,
                flags,
                book: BookId(0),
                metadata: BTreeMap::new(),
            })
            .await
            .unwrap();
    }
    ledger
        .create_asset(Asset::new(usd(), "USD", "$", 2))
        .await
        .unwrap();
    ledger
}

async fn deposit(ledger: &Arc<Ledger>, to: i64, amount: i64, reference: &str) -> Receipt {
    let transfer = TransferBuilder::new()
        .transfer(99, to, money(usd(), amount))
        .reference(reference)
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap()
}

/// A ledger built only through the commit path proves every claim. If this
/// fails, the walk reports a fault the engine actually produces.
#[tokio::test]
async fn a_ledger_built_through_the_commit_path_verifies() {
    let ledger = setup().await;
    deposit(&ledger, 1, 1000, "one").await;
    deposit(&ledger, 2, 400, "two").await;
    let pay = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 250))
        .reference("pay")
        .build()
        .unwrap();
    ledger.commit(pay).await.unwrap();

    let report = ledger.verify().await.unwrap();
    assert!(report.is_clean(), "findings: {:?}", report.findings);
    assert_eq!(report.transfers_checked, 3);
    assert_eq!(report.accounts_checked, 3);
}

/// A compaction consumes a live set and creates its net, so it conserves value
/// like any other entry and must not read as a fault.
#[tokio::test]
async fn a_ledger_holding_a_compaction_verifies() {
    let ledger = setup().await;
    for i in 0..4 {
        deposit(&ledger, 99, 100, &format!("mint-{i}")).await;
    }
    let folded = ledger.compact(99, &usd()).await.unwrap();
    assert!(folded.is_some(), "the live set had something to fold");

    let report = ledger.verify().await.unwrap();
    assert!(report.is_clean(), "findings: {:?}", report.findings);
}

/// Check 2. A record whose envelope is edited after the fact no longer hashes
/// to the id stored beside it.
#[tokio::test]
async fn an_edited_envelope_is_reported_as_tampered() {
    let ledger = setup().await;
    let receipt = deposit(&ledger, 1, 1000, "original").await;

    let mut record = ledger
        .store()
        .get_transfer(&receipt.transfer_id)
        .await
        .unwrap()
        .expect("the deposit is stored");
    record.envelope.metadata.insert("edited".into(), vec![1]);
    plant(&ledger, record).await;

    let report = ledger.verify().await.unwrap();
    let faults: Vec<_> = report
        .findings
        .iter()
        .filter(|f| matches!(f, Finding::Record { .. }))
        .collect();
    assert!(
        faults.iter().any(|f| matches!(
            f,
            Finding::Record {
                fault: RecordFault::IdMismatch { .. },
                ..
            }
        )),
        "expected an IdMismatch, got {faults:?}"
    );
}

/// Check 2's trap. A row that records no canonical version is unverifiable,
/// and calling it tampered would report every pre-018 row as a fault.
#[tokio::test]
async fn a_row_with_no_canonical_version_is_unverifiable() {
    let ledger = setup().await;
    let receipt = deposit(&ledger, 1, 1000, "legacy").await;

    let mut record = ledger
        .store()
        .get_transfer(&receipt.transfer_id)
        .await
        .unwrap()
        .expect("the deposit is stored");
    record.canonical_version = None;
    plant(&ledger, record).await;

    let report = ledger.verify().await.unwrap();
    assert!(
        report.findings.iter().any(|f| matches!(
            f,
            Finding::Record {
                fault: RecordFault::UnknownCanonicalVersion,
                ..
            }
        )),
        "expected UnknownCanonicalVersion, got {:?}",
        report.findings
    );
    assert!(
        !report.findings.iter().any(|f| matches!(
            f,
            Finding::Record {
                fault: RecordFault::IdMismatch { .. },
                ..
            }
        )),
        "an unverifiable row must not read as tampered"
    );
}

/// Check 4. A cache point that does not equal the fold up to its watermark
/// makes a cached read disagree with the live sum.
#[tokio::test]
async fn a_drifted_cache_point_is_reported() {
    let ledger = setup().await;
    deposit(&ledger, 1, 1000, "one").await;

    ledger
        .store()
        .append_balance_projection(
            &AccountId::new(1),
            BalanceCachePoint {
                balance: money(usd(), 4242),
                debit_total: money(usd(), 0),
                credit_total: money(usd(), 0),
                watermark: i64::MAX - 1,
            },
        )
        .await
        .unwrap();

    let report = ledger.verify().await.unwrap();
    match report
        .findings
        .iter()
        .find(|f| matches!(f, Finding::CachePointDrift { .. }))
    {
        Some(Finding::CachePointDrift {
            account,
            stored,
            recomputed,
            ..
        }) => {
            assert_eq!(*account, AccountId::new(1));
            assert_eq!(stored.minor_units(), 4242);
            assert_eq!(recomputed.minor_units(), 1000);
        }
        _ => panic!("expected CachePointDrift, got {:?}", report.findings),
    }
}

/// Check 5. A version chain that skips a number was written outside the one
/// transition path.
#[tokio::test]
async fn a_broken_version_chain_is_reported() {
    let ledger = setup().await;

    let mut jumped = Account {
        id: AccountId::new(1),
        version: 7,
        flags: AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT,
        book: BookId(0),
        metadata: BTreeMap::new(),
    };
    jumped.flags |= AccountFlags::FROZEN;
    plant_version(&ledger, jumped).await;

    let report = ledger.verify().await.unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| matches!(f, Finding::VersionChainBreak { .. })),
        "expected VersionChainBreak, got {:?}",
        report.findings
    );
}

/// Check 3, and the dangerous half of it. A posting a committed envelope
/// consumed that is back in the live index can be spent a second time, which is
/// the one thing the live index exists to prevent.
///
/// The other half, a live row with no immutable record, has no reachable plant
/// on the in-memory store: `create_postings` writes both tables together. Its
/// branch reads `PostingState::Missing`, which the store conformance suite
/// covers through `get_posting_states`.
#[tokio::test]
async fn a_spent_posting_back_in_the_live_index_is_reported() {
    let ledger = setup().await;
    deposit(&ledger, 1, 1000, "one").await;

    let live = ledger
        .store()
        .get_postings_by_account(1, Some(0), PostingScope::Asset(&usd()), PostingFilter::Live)
        .await
        .unwrap();
    let spendable = live
        .first()
        .expect("the deposit left a live posting")
        .clone();

    let pay = TransferBuilder::new()
        .transfer(1, 2, money(usd(), 1000))
        .reference("spend-it")
        .build()
        .unwrap();
    ledger.commit(pay).await.unwrap();
    assert!(
        ledger
            .store()
            .get_postings_by_account(1, Some(0), PostingScope::Asset(&usd()), PostingFilter::Live)
            .await
            .unwrap()
            .is_empty(),
        "the payment consumed the whole posting"
    );

    let mut tx = ledger.store().begin().await.unwrap();
    tx.create_postings(std::slice::from_ref(&spendable))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let report = ledger.verify().await.unwrap();
    match report
        .findings
        .iter()
        .find(|f| matches!(f, Finding::SpentButStillLive { .. }))
    {
        Some(Finding::SpentButStillLive { posting, .. }) => {
            assert_eq!(*posting, spendable.id);
        }
        _ => panic!("expected SpentButStillLive, got {:?}", report.findings),
    }
}

/// Write a record straight into the store through the transaction primitives,
/// below every guard the commit path runs. That is what an edit in the database
/// looks like from the walk's side, and the commit path cannot produce one.
async fn plant(ledger: &Arc<Ledger>, record: TransferRecord) {
    let mut tx = ledger.store().begin().await.unwrap();
    tx.record_transfer(&record, &[]).await.unwrap();
    tx.commit().await.unwrap();
}

/// Append an account version past the chain guard, the same way.
async fn plant_version(ledger: &Arc<Ledger>, account: Account) {
    let mut tx = ledger.store().begin().await.unwrap();
    tx.append_account_version(&account).await.unwrap();
    tx.commit().await.unwrap();
}
