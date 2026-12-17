//! Concurrency tests for `InMemoryStore`.
//!
//! The generated conformance suite drives the store through a single `&store`,
//! so it never puts two callers in a race on the same rows. The atomic commit
//! is the single-winner claim: of many commits that consume one posting,
//! exactly one can apply.

#![allow(missing_docs)]

use std::sync::Arc;

use kuatia_storage::events::{LedgerEvent, LedgerEventKind};
use kuatia_storage::mem_store::InMemoryStore;
use kuatia_storage::store::{
    AccountStore, BatchOutcome, CommitOutcome, CommitRejection, CommitRequest, CommitStore,
    PostingStore, TransferRecord, TransferStore, TransitionOutcome,
};
use kuatia_storage::store_tests::{seed_live, state_of};
use kuatia_types::*;
use std::collections::BTreeMap;

/// An amount of `asset` in minor units. These tests assert on ids and values,
/// and an amount compares by asset id, so the metadata here is filler.
fn money<V>(asset: u32, value: V) -> Amount
where
    Amount: From<(V, std::sync::Arc<Asset>)>,
{
    Amount::from((
        value,
        std::sync::Arc::new(Asset::new(AssetId::new(asset), "TEST", "$", 2)),
    ))
}

fn account(id: i64) -> Account {
    Account {
        id: AccountId::new(id),
        version: 1,
        flags: AccountFlags::empty(),
        book: BookId(0),
        metadata: BTreeMap::new(),
    }
}

/// The posting every commit in the race tries to spend. Its transfer id is
/// marked, so it cannot equal the own transfer id of a task in that race. A
/// commit that consumed and re-created the same posting id would leave it
/// spendable again, and a second task could then win as well.
fn funded() -> Posting {
    Posting::from_signed(
        PostingId {
            transfer: TransferId([0xAA; 32]),
            index: 0,
        },
        AccountId::new(1),
        &money(1, 100),
    )
    .expect("a test value fits the backing")
}

/// Many tasks commit transfers at once, and all of them consume the same
/// posting. The delete inside the commit is the atomic claim, so exactly one
/// task can apply, and every other must be refused as a double spend.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_commits_spend_a_posting_once() {
    const TASKS: u8 = 8;

    let store = Arc::new(InMemoryStore::new());
    for id in [1, 2] {
        store.create_account(account(id)).await.unwrap();
    }
    let p = funded();
    seed_live(store.as_ref(), 1, std::slice::from_ref(&p)).await;

    let mut handles = Vec::new();
    for t in 0..TASKS {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            let tid = TransferId([t; 32]);
            let create = vec![
                Posting::from_signed(
                    PostingId {
                        transfer: tid,
                        index: 0,
                    },
                    AccountId::new(2),
                    &money(1, 100),
                )
                .expect("a test value fits the backing"),
            ];
            let involved = [AccountId::new(1), AccountId::new(2)];
            store
                .commit_envelope(CommitRequest {
                    transfer_id: tid,
                    consume: &[p.id],
                    create: &create,
                    record: TransferRecord {
                        envelope: Envelope::default(),
                        receipt: Receipt { transfer_id: tid },
                        created_at: 1000,
                        canonical_version: None,
                    },
                    involved: &involved,
                    event: LedgerEvent {
                        seq: 0,
                        timestamp: 1000,
                        kind: LedgerEventKind::TransferCommitted { transfer_id: tid },
                    },
                })
                .await
                .unwrap()
        }));
    }

    let mut committed = 0;
    let mut rejected = 0;
    for h in handles {
        match h.await.unwrap() {
            CommitOutcome::Committed(_) => committed += 1,
            CommitOutcome::Rejected(CommitRejection::DoubleSpend(id)) => {
                assert_eq!(id, p.id);
                rejected += 1;
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    assert_eq!(committed, 1, "exactly one commit claims the posting");
    assert_eq!(rejected, i32::from(TASKS) - 1);
    assert_eq!(state_of(store.as_ref(), p.id).await, PostingState::Spent);
}

/// Commits and account transitions race on the same account. Both take the
/// account guard before any other, so the two atomic writers must not deadlock.
/// Whichever order they take, the commit either applied before the freeze, or
/// the freeze refused it. A half-applied state is not reachable.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_commit_and_transition_do_not_deadlock() {
    let store = Arc::new(InMemoryStore::new());
    for id in [1, 2] {
        store.create_account(account(id)).await.unwrap();
    }
    let p = funded();
    seed_live(store.as_ref(), 1, std::slice::from_ref(&p)).await;

    let committer = {
        let store = Arc::clone(&store);
        tokio::spawn(async move {
            let tid = TransferId([21; 32]);
            let create = vec![
                Posting::from_signed(
                    PostingId {
                        transfer: tid,
                        index: 0,
                    },
                    AccountId::new(2),
                    &money(1, 100),
                )
                .expect("a test value fits the backing"),
            ];
            let involved = [AccountId::new(1), AccountId::new(2)];
            store
                .commit_envelope(CommitRequest {
                    transfer_id: tid,
                    consume: &[p.id],
                    create: &create,
                    record: TransferRecord {
                        envelope: Envelope::default(),
                        receipt: Receipt { transfer_id: tid },
                        created_at: 1000,
                        canonical_version: None,
                    },
                    involved: &involved,
                    event: LedgerEvent {
                        seq: 0,
                        timestamp: 1000,
                        kind: LedgerEventKind::TransferCommitted { transfer_id: tid },
                    },
                })
                .await
                .unwrap()
        })
    };

    let freezer = {
        let store = Arc::clone(&store);
        tokio::spawn(async move {
            let mut next = account(2);
            next.version = 2;
            next.flags = AccountFlags::FROZEN;
            store
                .commit_transition(
                    next,
                    LedgerEvent {
                        seq: 0,
                        timestamp: 2000,
                        kind: LedgerEventKind::AccountFrozen {
                            account_id: AccountId::new(2),
                            version: 2,
                        },
                    },
                )
                .await
                .unwrap()
        })
    };

    let commit = committer.await.unwrap();
    assert_eq!(freezer.await.unwrap(), TransitionOutcome::Applied);

    match commit {
        CommitOutcome::Committed(_) => {
            assert_eq!(state_of(store.as_ref(), p.id).await, PostingState::Spent)
        }
        CommitOutcome::Rejected(CommitRejection::AccountFrozen(id)) => {
            assert_eq!(id, AccountId::new(2));
            assert_eq!(state_of(store.as_ref(), p.id).await, PostingState::Live);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
}

/// The owned parts a [`CommitRequest`] borrows from, so one task can hold a
/// whole batch alive.
struct Leg {
    transfer_id: TransferId,
    consume: Vec<PostingId>,
    create: Vec<Posting>,
    involved: Vec<AccountId>,
}

impl Leg {
    fn new(transfer_id: TransferId, consume: Vec<PostingId>, create: Vec<Posting>) -> Self {
        let mut involved: Vec<AccountId> = create.iter().map(|p| p.owner).collect();
        involved.push(AccountId::new(1));
        involved.sort();
        involved.dedup();
        Self {
            transfer_id,
            consume,
            create,
            involved,
        }
    }

    fn request(&self) -> CommitRequest<'_> {
        CommitRequest {
            transfer_id: self.transfer_id,
            consume: &self.consume,
            create: &self.create,
            record: TransferRecord {
                envelope: Envelope::default(),
                receipt: Receipt {
                    transfer_id: self.transfer_id,
                },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &self.involved,
            event: LedgerEvent {
                seq: 0,
                timestamp: 1000,
                kind: LedgerEventKind::TransferCommitted {
                    transfer_id: self.transfer_id,
                },
            },
        }
    }
}

/// Two batches race for one posting, and each contends only in its second
/// request. Exactly one batch applies. The loser must leave nothing behind,
/// its first request included, which is the whole claim of an atomic batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_batches_spend_a_posting_once() {
    let store = Arc::new(InMemoryStore::new());
    for id in [1, 2, 3, 99] {
        store.create_account(account(id)).await.unwrap();
    }
    let p = funded();
    seed_live(store.as_ref(), 1, std::slice::from_ref(&p)).await;

    let mut handles = Vec::new();
    for marker in [0xD1u8, 0xD2u8] {
        let store = Arc::clone(&store);
        let p = p.clone();
        handles.push(tokio::spawn(async move {
            let first = TransferId([marker; 32]);
            let mut second_bytes = [marker; 32];
            second_bytes[0] = marker.wrapping_add(1);
            let second = TransferId(second_bytes);

            let legs = [
                Leg::new(
                    first,
                    vec![],
                    vec![
                        Posting::from_signed(
                            PostingId {
                                transfer: first,
                                index: 0,
                            },
                            AccountId::new(2),
                            &money(1, 50),
                        )
                        .expect("a test value fits the backing"),
                        Posting::from_signed(
                            PostingId {
                                transfer: first,
                                index: 1,
                            },
                            AccountId::new(99),
                            &money(1, -50),
                        )
                        .expect("a test value fits the backing"),
                    ],
                ),
                Leg::new(
                    second,
                    vec![p.id],
                    vec![
                        Posting::from_signed(
                            PostingId {
                                transfer: second,
                                index: 0,
                            },
                            AccountId::new(3),
                            &money(1, 100),
                        )
                        .expect("a test value fits the backing"),
                    ],
                ),
            ];

            let outcome = store
                .commit_batch(legs.iter().map(Leg::request).collect())
                .await
                .unwrap();
            (first, second, outcome)
        }));
    }

    let mut committed = 0;
    let mut rejected = 0;
    for h in handles {
        let (first, second, outcome) = h.await.unwrap();
        match outcome {
            BatchOutcome::Committed(receipts) => {
                assert_eq!(receipts.len(), 2);
                committed += 1;
            }
            BatchOutcome::Rejected { index, reason } => {
                assert_eq!(index, 1);
                assert_eq!(reason, CommitRejection::DoubleSpend(p.id));
                // The first request of the losing batch must be gone too.
                assert!(store.get_transfer(&first).await.unwrap().is_none());
                assert!(store.get_transfer(&second).await.unwrap().is_none());
                rejected += 1;
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    assert_eq!(committed, 1, "exactly one batch claims the posting");
    assert_eq!(rejected, 1);
    assert_eq!(state_of(store.as_ref(), p.id).await, PostingState::Spent);

    // Exactly one batch funded account 2, so the loser's credit is absent.
    let live = store
        .get_postings_by_account(2, None, Some(&AssetId::new(1)), PostingFilter::Live)
        .await
        .unwrap();
    assert_eq!(live.len(), 1, "the losing batch left a posting behind");
}

/// Two batches that share an account but contend for no posting both apply.
/// They take the same guards in the same order, so neither can deadlock
/// against the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_batches_sharing_an_account_do_not_deadlock() {
    let store = Arc::new(InMemoryStore::new());
    for id in [1, 2, 99] {
        store.create_account(account(id)).await.unwrap();
    }

    let mut handles = Vec::new();
    for marker in [0xE1u8, 0xE2u8] {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            let legs: Vec<Leg> = (0..2u8)
                .map(|n| {
                    let mut bytes = [marker; 32];
                    bytes[0] = n;
                    let tid = TransferId(bytes);
                    Leg::new(
                        tid,
                        vec![],
                        vec![
                            Posting::from_signed(
                                PostingId {
                                    transfer: tid,
                                    index: 0,
                                },
                                AccountId::new(2),
                                &money(1, 10),
                            )
                            .expect("a test value fits the backing"),
                            Posting::from_signed(
                                PostingId {
                                    transfer: tid,
                                    index: 1,
                                },
                                AccountId::new(99),
                                &money(1, -10),
                            )
                            .expect("a test value fits the backing"),
                        ],
                    )
                })
                .collect();
            store
                .commit_batch(legs.iter().map(Leg::request).collect())
                .await
                .unwrap()
        }));
    }

    for h in handles {
        let outcome = h.await.unwrap();
        assert!(
            matches!(outcome, BatchOutcome::Committed(ref r) if r.len() == 2),
            "a batch did not apply: {outcome:?}"
        );
    }

    let live = store
        .get_postings_by_account(2, None, Some(&AssetId::new(1)), PostingFilter::Live)
        .await
        .unwrap();
    assert_eq!(live.len(), 4);
}
