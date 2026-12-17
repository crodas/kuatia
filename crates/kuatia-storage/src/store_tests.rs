//! Generic conformance test suite for [`Store`] implementations.
//!
//! Use the [`store_tests!`](crate::store_tests!) macro to generate the full
//! suite for any Store impl.
//!
//! ```text
//! async fn new_store() -> MyStore { MyStore::new() }
//! kuatia_storage::store_tests!(new_store);
//! ```

use std::collections::BTreeMap;

use kuatia_types::internals;
use kuatia_types::internals::Cent;
use kuatia_types::*;
use std::sync::Arc;

use crate::error::StoreError;
use crate::events::{LedgerEvent, LedgerEventKind};
use crate::store::*;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn make_account(id: i64, flags: AccountFlags) -> Account {
    Account {
        id: AccountId::new(id),
        version: 1,
        flags,
        book: BookId(0),
        metadata: BTreeMap::new(),
    }
}

/// An amount of `asset` in minor units. These tests assert on ids and values,
/// and an amount compares by asset id, so the metadata here is filler.
fn money<V>(asset: u32, value: V) -> Amount
where
    Amount: From<(V, Arc<Asset>)>,
{
    Amount::from((
        value,
        Arc::new(Asset::new(AssetId::new(asset), "TEST", "$", 2)),
    ))
}

/// Split a signed test value into the side it lands on and its magnitude, the
/// way a stored row comes back. The fixtures here state a signed number,
/// because that is what an amount column keeps.
fn leg(asset: u32, value: Cent) -> (Side, Amount) {
    if value.is_negative() {
        let magnitude = value
            .checked_neg()
            .expect("a test value is not the backing minimum");
        return (Side::Debit, money(asset, magnitude));
    }
    (Side::Credit, money(asset, value))
}

fn make_posting(
    transfer_hash: [u8; 32],
    index: u16,
    owner: i64,
    asset: u32,
    value: i64,
) -> Posting {
    let (side, amount) = leg(asset, Cent::from(value));
    Posting {
        id: PostingId {
            transfer: TransferId(transfer_hash),
            index,
        },
        owner: AccountId::new(owner),
        side,
        amount,
    }
}

fn make_posting_sub(
    transfer_hash: [u8; 32],
    index: u16,
    owner: i64,
    sub: i64,
    asset: u32,
    value: i64,
) -> Posting {
    let (side, amount) = leg(asset, Cent::from(value));
    Posting {
        id: PostingId {
            transfer: TransferId(transfer_hash),
            index,
        },
        owner: AccountId::with_sub(owner, sub),
        side,
        amount,
    }
}

fn make_envelope_with_book(book: BookId) -> (Envelope, TransferId) {
    let t = EnvelopeBuilder::new()
        .creates(vec![
            NewPosting::new(AccountId::new(1), Side::Credit, money(1, Cent::from(100))),
            NewPosting::new(AccountId::new(99), Side::Debit, money(1, Cent::from(100))),
        ])
        .book(book)
        .build();
    // Use book id to create distinct TransferIds.
    let mut tid_bytes = [0u8; 32];
    tid_bytes[0] = book.0 as u8;
    tid_bytes[1] = 42;
    (t, TransferId(tid_bytes))
}

fn make_envelope() -> (Envelope, TransferId) {
    let t = EnvelopeBuilder::new()
        .creates(vec![
            NewPosting::new(AccountId::new(1), Side::Credit, money(1, Cent::from(100))),
            NewPosting::new(AccountId::new(99), Side::Debit, money(1, Cent::from(100))),
        ])
        .build();
    // Use a fixed TransferId: a store test needs no content address.
    let tid = TransferId([42; 32]);
    (t, tid)
}

/// Account record for an arbitrary owner. It permits overdraft, so a seed can
/// plant a debit leg and the floor guard of the commit stays quiet.
fn seed_account(id: AccountId) -> Account {
    Account {
        id,
        version: 1,
        flags: AccountFlags::empty(),
        book: BookId(0),
        metadata: BTreeMap::new(),
    }
}

/// Apply one transfer through `commit_envelope`, the store's only posting
/// write. Every referenced owner is created first because the commit's
/// freeze/close guard refuses an unknown account.
///
/// Asserts the outcome is `Committed`. A transfer id reused within one test is
/// an idempotent replay that applies nothing. The test would then run against
/// an unseeded store.
async fn commit_as(
    store: &(impl Store + 'static),
    tid: TransferId,
    consume: &[PostingId],
    create: &[Posting],
    created_at: i64,
    book: BookId,
) {
    let mut involved: Vec<AccountId> = create.iter().map(|p| p.owner).collect();
    if !consume.is_empty() {
        for p in store.get_postings(consume).await.unwrap() {
            involved.push(p.owner);
        }
    }
    involved.sort();
    involved.dedup();
    for owner in &involved {
        store.create_account(seed_account(*owner)).await.unwrap();
    }

    // Register every asset the postings name. A posting read resolves its
    // asset definition from the registry, so a backend that stores the id in a
    // column has somewhere to resolve it from.
    let mut assets: Vec<u32> = create.iter().map(|p| p.asset().0).collect();
    assets.sort();
    assets.dedup();
    for asset in assets {
        store.create_asset(seed_asset(asset)).await.unwrap();
    }

    let envelope = EnvelopeBuilder::new()
        .consumes(consume.to_vec())
        .creates(
            create
                .iter()
                .map(|p| NewPosting::new(p.owner, p.side, p.amount.clone()))
                .collect(),
        )
        .book(book)
        .build();

    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume,
            create,
            record: TransferRecord {
                envelope,
                receipt: Receipt { transfer_id: tid },
                created_at,
                canonical_version: None,
            },
            involved: &involved,
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Committed(_)),
        "seed commit {tid:?} did not apply: {outcome:?}"
    );
}

/// Transfer id for a seed commit, marked so it can never collide with a
/// transfer id a test mints for itself.
fn seed_tid(marker: u8, tag: u8) -> TransferId {
    let mut bytes = [tag; 32];
    bytes[0] = marker;
    TransferId(bytes)
}

/// Seed `create` as live postings. `tag` tells one seed transfer from another,
/// so two seeds in one test need different tags.
///
/// A seed commits at time zero. So it sorts before the transfers a test
/// queries, and it stays outside their time windows.
pub async fn seed_live(store: &(impl Store + 'static), tag: u8, create: &[Posting]) {
    commit_as(store, seed_tid(0xFE, tag), &[], create, 0, BookId(0)).await;
}

/// Spend `ids`, the only route to a spent posting now that the atomic commit is
/// the sole posting write.
pub async fn spend_live(store: &(impl Store + 'static), tag: u8, ids: &[PostingId]) {
    commit_as(store, seed_tid(0xFD, tag), ids, &[], 0, BookId(0)).await;
}

/// Fetch the derived [`PostingState`] of a single posting.
pub async fn state_of(store: &(impl Store + 'static), id: PostingId) -> PostingState {
    store.get_posting_states(&[id]).await.unwrap()[0]
}

/// Persist `envelope` as a committed transfer, and derive its created postings
/// the way the ledger does (`PostingId { transfer: tid, index }`).
async fn commit_record(
    store: &(impl Store + 'static),
    envelope: Envelope,
    tid: TransferId,
    created_at: i64,
) {
    let create: Vec<Posting> = envelope
        .creates()
        .iter()
        .enumerate()
        .map(|(i, np)| Posting {
            id: PostingId {
                transfer: tid,
                index: i as u16,
            },
            owner: np.owner,
            side: np.side,
            amount: np.amount.clone(),
        })
        .collect();
    commit_as(store, tid, &[], &create, created_at, envelope.book()).await;
}

// ---------------------------------------------------------------------------
// AccountStore tests
// ---------------------------------------------------------------------------

/// Create an account and retrieve it.
pub async fn create_and_get_account(store: &(impl Store + 'static)) {
    let acc = make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT);
    assert_eq!(store.create_account(acc.clone()).await.unwrap(), 1);
    let got = store.get_account(&AccountId::new(1)).await.unwrap();
    assert_eq!(got.id, acc.id);
    assert_eq!(got.version, 1);
    // The balance constraint lives in `flags`; it must survive the round-trip.
    assert_eq!(got.flags, acc.flags);
}

/// Duplicate account creation lands nothing and reports 0.
pub async fn create_duplicate_account_reports_zero(store: &(impl Store + 'static)) {
    let acc = make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT);
    assert_eq!(store.create_account(acc.clone()).await.unwrap(), 1);
    assert_eq!(store.create_account(acc).await.unwrap(), 0);
}

/// Get non-existent account returns NotFound.
pub async fn get_missing_account_fails(store: &(impl Store + 'static)) {
    let err = store.get_account(&AccountId::new(999)).await.unwrap_err();
    assert!(matches!(err, StoreError::NotFound(_)));
}

/// Fetch multiple accounts in one call.
pub async fn get_accounts_batch(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    store
        .create_account(make_account(2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    let accs = store
        .get_accounts(&[AccountId::new(1), AccountId::new(2)])
        .await
        .unwrap();
    assert_eq!(accs.len(), 2);
}

/// Account history returns all versions.
pub async fn get_account_history(store: &(impl Store + 'static)) {
    let acc = make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT);
    store.create_account(acc.clone()).await.unwrap();

    let mut v2 = acc.clone();
    v2.version = 2;
    v2.flags = AccountFlags::FROZEN;
    store
        .commit_transition(
            v2,
            LedgerEvent {
                seq: 0,
                timestamp: 1000,
                kind: LedgerEventKind::AccountFrozen {
                    account_id: AccountId::new(1),
                    version: 2,
                },
            },
        )
        .await
        .unwrap();

    let history = store.get_account_history(&AccountId::new(1)).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].version, 1);
    assert_eq!(history[1].version, 2);
}

/// List accounts returns latest version of each.
pub async fn list_accounts(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    store
        .create_account(make_account(2, AccountFlags::empty()))
        .await
        .unwrap();
    let list = store.list_accounts().await.unwrap();
    assert_eq!(list.len(), 2);
}

// ---------------------------------------------------------------------------
// PostingStore tests
// ---------------------------------------------------------------------------

/// A commit with an empty deactivate creates new postings.
pub async fn commit_creates_postings(store: &(impl Store + 'static)) {
    let p = make_posting([1; 32], 0, 1, 1, 100);
    seed_live(store, 200, std::slice::from_ref(&p)).await;

    let got = store.get_postings(&[p.id]).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].amount.minor_units(), 100);
}

/// Get non-existent posting returns NotFound.
pub async fn get_postings_missing_fails(store: &(impl Store + 'static)) {
    let missing = PostingId {
        transfer: TransferId([0; 32]),
        index: 0,
    };
    let err = store.get_postings(&[missing]).await.unwrap_err();
    assert!(matches!(err, StoreError::NotFound(_)));
}

/// Filter postings by account, asset, and status.
pub async fn get_postings_by_account_filters(store: &(impl Store + 'static)) {
    let p1 = make_posting([1; 32], 0, 1, 1, 100);
    let p2 = make_posting([1; 32], 1, 1, 2, 200);
    let p3 = make_posting([1; 32], 2, 2, 1, 300);
    seed_live(store, 200, &[p1, p2, p3]).await;

    let all = store
        .get_postings_by_account(1, None, None, PostingFilter::All)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);

    let filtered = store
        .get_postings_by_account(1, None, Some(&AssetId::new(1)), PostingFilter::All)
        .await
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].amount.minor_units(), 100);

    let active = store
        .get_postings_by_account(1, None, None, PostingFilter::Live)
        .await
        .unwrap();
    assert_eq!(active.len(), 2);
}

/// Postings are segregated by subaccount. A read of a base id spans every
/// subaccount, a subaccount filter restricts to one, and no read ever sums
/// across subaccounts.
pub async fn get_postings_by_subaccount(store: &(impl Store + 'static)) {
    // Base account 1 holds three postings across two subaccounts of asset 1.
    let main = make_posting_sub([7; 32], 0, 1, 0, 1, 100);
    let sub7a = make_posting_sub([7; 32], 1, 1, 7, 1, 200);
    let sub7b = make_posting_sub([7; 32], 2, 1, 7, 1, 50);
    seed_live(store, 0, &[main, sub7a, sub7b]).await;

    // sub = None spans every subaccount of base id 1.
    let all = store
        .get_postings_by_account(1, None, Some(&AssetId::new(1)), PostingFilter::All)
        .await
        .unwrap();
    assert_eq!(all.len(), 3);

    // sub = Some(0) is the main account only.
    let main_only = store
        .get_postings_by_account(1, Some(0), Some(&AssetId::new(1)), PostingFilter::All)
        .await
        .unwrap();
    assert_eq!(main_only.len(), 1);
    assert_eq!(main_only[0].amount.minor_units(), 100);
    assert_eq!(main_only[0].owner, AccountId::new(1));

    // sub = Some(7) is that subaccount only; its two postings are never folded
    // into the main account's figure.
    let sub_only = store
        .get_postings_by_account(1, Some(7), Some(&AssetId::new(1)), PostingFilter::All)
        .await
        .unwrap();
    assert_eq!(sub_only.len(), 2);
    assert!(
        sub_only
            .iter()
            .all(|p| p.owner == AccountId::with_sub(1, 7))
    );

    // A subaccount that was never used returns nothing.
    let empty = store
        .get_postings_by_account(1, Some(9), None, PostingFilter::All)
        .await
        .unwrap();
    assert!(empty.is_empty());
}

/// Query postings with pagination.
pub async fn query_postings_pagination(store: &(impl Store + 'static)) {
    // Create 5 postings for account 1, asset 1
    let postings: Vec<Posting> = (0..5)
        .map(|i| make_posting([1; 32], i, 1, 1, (i as i64 + 1) * 100))
        .collect();
    seed_live(store, 200, &postings).await;

    // Page 1: first 2
    let page1 = store
        .query_postings(&PostingQuery {
            account: 1,
            sub: None,
            asset: None,
            filter: PostingFilter::All,
            limit: Some(2),
            offset: Some(0),
        })
        .await
        .unwrap();
    assert_eq!(page1.items.len(), 2);
    assert_eq!(page1.total, 5);

    // Page 2: next 2
    let page2 = store
        .query_postings(&PostingQuery {
            account: 1,
            sub: None,
            asset: None,
            filter: PostingFilter::All,
            limit: Some(2),
            offset: Some(2),
        })
        .await
        .unwrap();
    assert_eq!(page2.items.len(), 2);
    assert_eq!(page2.total, 5);

    // Page 3: last 1
    let page3 = store
        .query_postings(&PostingQuery {
            account: 1,
            sub: None,
            asset: None,
            filter: PostingFilter::All,
            limit: Some(2),
            offset: Some(4),
        })
        .await
        .unwrap();
    assert_eq!(page3.items.len(), 1);
    assert_eq!(page3.total, 5);

    // With asset filter
    let filtered = store
        .query_postings(&PostingQuery {
            account: 1,
            sub: None,
            asset: Some(AssetId::new(1)),
            filter: PostingFilter::All,
            limit: Some(10),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(filtered.total, 5);
    assert_eq!(filtered.items.len(), 5);
}

/// `get_posting_states` reflects live-index membership across every derived
/// state: active, spent and absent.
pub async fn get_posting_states_reflect_membership(store: &(impl Store + 'static)) {
    let active = make_posting([9; 32], 0, 1, 1, 100);
    let spent = make_posting([9; 32], 1, 1, 1, 300);
    let missing = PostingId {
        transfer: TransferId([0xEE; 32]),
        index: 0,
    };
    seed_live(store, 9, &[active.clone(), spent.clone()]).await;
    spend_live(store, 10, &[spent.id]).await;

    let states = store
        .get_posting_states(&[active.id, spent.id, missing])
        .await
        .unwrap();
    assert_eq!(
        states,
        vec![
            PostingState::Live,
            PostingState::Spent,
            PostingState::Missing,
        ]
    );
}

/// `get_posting_states` stays aligned to input order for a larger batch, with
/// ids interleaved out of insertion order and repeated. This guards the batched
/// SQL path. That path fetches each state table as a set, and must rebuild the
/// per-id state by position, where a duplicate resolves to the same state.
pub async fn get_posting_states_batch_preserves_order(store: &(impl Store + 'static)) {
    let active = make_posting([7; 32], 0, 1, 1, 100);
    let other = make_posting([7; 32], 1, 1, 1, 200);
    let spent = make_posting([7; 32], 2, 1, 1, 300);
    let missing = PostingId {
        transfer: TransferId([0xAB; 32]),
        index: 5,
    };
    seed_live(store, 7, &[active.clone(), other.clone(), spent.clone()]).await;
    spend_live(store, 8, &[spent.id]).await;

    let query = [missing, spent.id, active.id, other.id, active.id, missing];
    let states = store.get_posting_states(&query).await.unwrap();
    assert_eq!(
        states,
        vec![
            PostingState::Missing,
            PostingState::Spent,
            PostingState::Live,
            PostingState::Live,
            PostingState::Live,
            PostingState::Missing,
        ]
    );

    // Empty input returns an empty vec (the batched path guards this).
    assert!(store.get_posting_states(&[]).await.unwrap().is_empty());
}

/// A consumed posting is removed from the indexes but stays in the immutable
/// table forever: `get_postings` still returns it while its state is `Spent`.
pub async fn spent_posting_remains_in_immutable_table(store: &(impl Store + 'static)) {
    let p = make_posting([0xA1; 32], 0, 1, 1, 100);
    seed_live(store, 0, std::slice::from_ref(&p)).await;
    spend_live(store, 1, &[p.id]).await;

    let got = store.get_postings(&[p.id]).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].amount.minor_units(), 100);
    assert_eq!(state_of(store, p.id).await, PostingState::Spent);
}

/// The audit walk's read: the whole live index, across accounts, paged by the
/// posting id. A spent posting is absent, and the pages partition the set with
/// no repeat and no gap, which is what ordering by a unique key buys.
pub async fn page_live_postings_walks_every_account(store: &(impl Store + 'static)) {
    let first = make_posting([0xC1; 32], 0, 1, 1, 100);
    let second = make_posting([0xC1; 32], 1, 2, 1, 200);
    let third = make_posting([0xC2; 32], 0, 3, 1, 300);
    let spent = make_posting([0xC2; 32], 1, 4, 1, 400);
    seed_live(
        store,
        0xC1,
        &[first.clone(), second.clone(), third.clone(), spent.clone()],
    )
    .await;
    spend_live(store, 0xC3, &[spent.id]).await;

    let all = store.page_live_postings(None, 100).await.unwrap();
    let ids: Vec<_> = all.iter().map(|p| p.id).collect();
    assert_eq!(
        ids,
        vec![first.id, second.id, third.id],
        "the live index spans every account, and the spent row is gone"
    );

    // Walk it one page at a time and rebuild the same sequence.
    let mut walked = Vec::new();
    let mut after = None;
    loop {
        let page = store.page_live_postings(after, 2).await.unwrap();
        if page.is_empty() {
            break;
        }
        after = page.last().map(|p| p.id);
        walked.extend(page.into_iter().map(|p| p.id));
    }
    assert_eq!(walked, ids, "paging must partition the live set exactly");
}

/// The `Live` filter returns the postings that carry the balance, and excludes
/// the spent ones.
pub async fn get_postings_by_account_live_filter(store: &(impl Store + 'static)) {
    let first = make_posting([0xB2; 32], 0, 1, 1, 100);
    let second = make_posting([0xB2; 32], 1, 1, 1, 200);
    let spent = make_posting([0xB2; 32], 2, 1, 1, 300);
    seed_live(store, 0xB2, &[first.clone(), second.clone(), spent.clone()]).await;
    spend_live(store, 0xB3, &[spent.id]).await;

    let live = store
        .get_postings_by_account(1, None, None, PostingFilter::Live)
        .await
        .unwrap();
    let mut ids: Vec<PostingId> = live.iter().map(|p| p.id).collect();
    ids.sort_by_key(|id| id.index);
    assert_eq!(ids, vec![first.id, second.id]);
}

/// An envelope that consumes a whole live set and creates one posting folds
/// that set, and one that creates nothing empties it. A compaction of an
/// account whose postings net to zero is the second shape (ADR-0024). The
/// store has to apply it like any other commit, so the consumed rows leave the
/// live index and stay in the immutable one.
pub async fn commit_folds_a_live_set_into_one_posting(store: &(impl Store + 'static)) {
    let account = AccountId::new(72);
    let asset = AssetId::new(1);
    let first = make_posting([0xE1; 32], 0, 72, 1, -300);
    let second = make_posting([0xE1; 32], 1, 72, 1, 100);
    let third = make_posting([0xE1; 32], 2, 72, 1, 200);
    seed_live(store, 0xE1, &[first.clone(), second.clone(), third.clone()]).await;

    // Net zero, so the fold creates nothing at all.
    commit_as(
        store,
        seed_tid(0xE2, 1),
        &[first.id, second.id, third.id],
        &[],
        1,
        BookId(0),
    )
    .await;

    assert_eq!(store.live_posting_count(&account, &asset).await.unwrap(), 0);
    assert_eq!(
        store.live_balance(&account, &asset).await.unwrap(),
        money(1, 0)
    );
    for id in [first.id, second.id, third.id] {
        assert_eq!(state_of(store, id).await, PostingState::Spent);
    }
    // The immutable record still holds every one of them.
    assert_eq!(
        store
            .get_postings_by_account(72, None, Some(&asset), PostingFilter::All)
            .await
            .unwrap()
            .len(),
        3
    );

    // Now the other shape: a set that nets to a value folds into one posting.
    let fourth = make_posting([0xE3; 32], 0, 72, 1, -500);
    let fifth = make_posting([0xE3; 32], 1, 72, 1, 150);
    seed_live(store, 0xE3, &[fourth.clone(), fifth.clone()]).await;
    let netted = make_posting([0xE4; 32], 0, 72, 1, -350);
    let created = [netted.clone()];
    commit_as(
        store,
        seed_tid(0xE4, 1),
        &[fourth.id, fifth.id],
        &created,
        2,
        BookId(0),
    )
    .await;

    assert_eq!(store.live_posting_count(&account, &asset).await.unwrap(), 1);
    assert_eq!(
        store.live_balance(&account, &asset).await.unwrap(),
        money(1, -350)
    );
    assert_eq!(state_of(store, netted.id).await, PostingState::Live);
}

/// `live_posting_count` counts the live rows of one `(account, asset)` pair,
/// and nothing else. It is what compaction asks before it reads a live set, so
/// a spent row, another asset or another subaccount must not inflate it.
pub async fn live_posting_count_counts_one_account_and_asset(store: &(impl Store + 'static)) {
    let account = AccountId::new(71);
    let asset = AssetId::new(1);
    assert_eq!(store.live_posting_count(&account, &asset).await.unwrap(), 0);

    let first = make_posting([0xD4; 32], 0, 71, 1, 100);
    let second = make_posting([0xD4; 32], 1, 71, 1, -40);
    let spent = make_posting([0xD4; 32], 2, 71, 1, 300);
    let other_asset = make_posting([0xD4; 32], 3, 71, 2, 500);
    let other_sub = make_posting_sub([0xD4; 32], 4, 71, 9, 1, 600);
    seed_live(
        store,
        0xD4,
        &[
            first.clone(),
            second.clone(),
            spent.clone(),
            other_asset.clone(),
            other_sub.clone(),
        ],
    )
    .await;
    spend_live(store, 0xD5, &[spent.id]).await;

    assert_eq!(store.live_posting_count(&account, &asset).await.unwrap(), 2);
    assert_eq!(
        store
            .live_posting_count(&account, &AssetId::new(2))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .live_posting_count(&AccountId::with_sub(71, 9), &asset)
            .await
            .unwrap(),
        1
    );
}

/// `live_balance` agrees with a sum of the same live postings in Rust, and
/// keeps assets and subaccounts apart. This is the differential check on the
/// backends that push the sum into the database (ADR-0016). The oracle is the
/// `get_postings_by_account` plus `Cent::checked_sum` path the ledger used
/// before.
pub async fn live_balance_matches_rust_sum(store: &(impl Store + 'static)) {
    let account = AccountId::new(70);
    let asset = AssetId::new(1);
    // A balance answers in an asset, so the asset has to be registered: that is
    // what lets a zero balance name the same asset a non-zero one does.
    for id in [1, 2] {
        store.create_asset(seed_asset(id)).await.unwrap();
    }

    assert_eq!(
        store.live_balance(&account, &asset).await.unwrap(),
        money(1, 0)
    );

    let active = make_posting([0xC7; 32], 0, 70, 1, 900);
    let negative = make_posting([0xC7; 32], 1, 70, 1, -250);
    let spent = make_posting([0xC7; 32], 2, 70, 1, 10_000);
    let other_asset = make_posting([0xC7; 32], 3, 70, 2, 77);
    let other_sub = make_posting_sub([0xC7; 32], 4, 70, 9, 1, 500);
    seed_live(
        store,
        0xC7,
        &[
            active.clone(),
            negative.clone(),
            spent.clone(),
            other_asset.clone(),
            other_sub.clone(),
        ],
    )
    .await;
    spend_live(store, 0xC8, &[spent.id]).await;

    for (account, asset) in [
        (account, asset),
        (account, AssetId::new(2)),
        (AccountId::with_sub(70, 9), asset),
    ] {
        let live = store
            .get_postings_by_account(
                account.id,
                Some(account.sub),
                Some(&asset),
                PostingFilter::Live,
            )
            .await
            .unwrap();
        let expected =
            Cent::checked_sum(live.iter().map(|p| internals::cent(&p.signed()))).unwrap();
        assert_eq!(
            store.live_balance(&account, &asset).await.unwrap(),
            money(asset.0, expected),
            "live_balance disagreed for {account:?} / {asset:?}"
        );
    }

    assert_eq!(
        store.live_balance(&account, &asset).await.unwrap(),
        money(1, 650)
    );
}

/// The set read answers in input order, and it agrees with the per-key read at
/// every key, a key with no live posting included. A grouped aggregate returns
/// no row for an empty group, and that key is zero and not missing.
pub async fn live_balances_agree_with_the_single_read(store: &(impl Store + 'static)) {
    for id in [1, 2] {
        store.create_asset(seed_asset(id)).await.unwrap();
    }
    seed_live(
        store,
        0xC9,
        &[
            make_posting([0xC9; 32], 0, 71, 1, 900),
            make_posting([0xC9; 32], 1, 71, 1, -250),
            make_posting([0xC9; 32], 2, 71, 2, 77),
            make_posting_sub([0xC9; 32], 3, 71, 9, 1, 500),
        ],
    )
    .await;

    let keys = [
        (AccountId::new(71), AssetId::new(2)),
        (AccountId::with_sub(71, 9), AssetId::new(1)),
        (AccountId::new(71), AssetId::new(1)),
        (AccountId::new(404), AssetId::new(1)),
    ];
    let set = store.live_balances(&keys).await.unwrap();

    assert_eq!(set.len(), keys.len());
    for ((account, asset), balance) in keys.iter().zip(&set) {
        assert_eq!(
            *balance,
            store.live_balance(account, asset).await.unwrap(),
            "live_balances disagreed for {account:?} / {asset:?}"
        );
    }
    assert_eq!(set[0], money(2, 77));
    assert_eq!(set[3], money(1, 0));
}

/// A commit indexes its transfer under exactly the `involved` set the caller
/// supplies, and derives participation from nowhere else. Account 7 owns no
/// posting at all. So the transfer is found for it only if the backend trusts
/// `involved`, and a backend that derived participation from the postings would
/// disagree here.
pub async fn commit_indexes_involved_accounts(store: &(impl Store + 'static)) {
    let consumed = PostingId {
        transfer: TransferId([9; 32]),
        index: 0,
    };
    let tid = TransferId([7; 32]);
    let create = vec![make_posting(tid.0, 0, 8, 1, 100)];
    let envelope = EnvelopeBuilder::new()
        .consumes(vec![consumed])
        .creates(vec![NewPosting::new(
            AccountId::new(8),
            Side::Credit,
            money(1, Cent::from(100)),
        )])
        .build();
    let involved = [AccountId::new(8), AccountId::new(7)];
    for id in involved {
        store.create_account(seed_account(id)).await.unwrap();
    }

    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: &create,
            record: TransferRecord {
                envelope,
                receipt: Receipt { transfer_id: tid },
                created_at: 2000,
                canonical_version: None,
            },
            involved: &involved,
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert!(matches!(outcome, CommitOutcome::Committed(_)));

    let for_consumed = store.get_transfers_for_account(7, None).await.unwrap();
    assert_eq!(for_consumed.len(), 1);
    assert_eq!(for_consumed[0].receipt.transfer_id, tid);

    let for_created = store.get_transfers_for_account(8, None).await.unwrap();
    assert_eq!(for_created.len(), 1);
    assert_eq!(for_created[0].receipt.transfer_id, tid);
}

/// `append_event` is idempotent on the dedup key of a transfer. A second append
/// of the same `TransferCommitted` returns the seq that is already there, and
/// duplicates no row.
pub async fn append_event_idempotent(store: &(impl Store + 'static)) {
    let event = LedgerEvent {
        seq: 0,
        timestamp: 1000,
        kind: LedgerEventKind::TransferCommitted {
            transfer_id: TransferId([8; 32]),
        },
    };
    let seq1 = store.append_event(&event).await.unwrap();
    let seq2 = store.append_event(&event).await.unwrap();
    assert_eq!(seq1, seq2);
    assert_eq!(store.get_events_since(0, 10).await.unwrap().len(), 1);
}

/// `append_event` is idempotent on the `(account, version)` key of a lifecycle
/// transition. A second append of the same `AccountFrozen`, which is the
/// crash-recovery replay, returns the seq that is already there and duplicates
/// no row. The same account frozen at a *different* version is a distinct
/// event.
pub async fn append_event_transition_idempotent(store: &(impl Store + 'static)) {
    let frozen_v2 = LedgerEvent {
        seq: 0,
        timestamp: 1000,
        kind: LedgerEventKind::AccountFrozen {
            account_id: AccountId::new(7),
            version: 2,
        },
    };
    let seq1 = store.append_event(&frozen_v2).await.unwrap();
    let seq2 = store.append_event(&frozen_v2).await.unwrap();
    assert_eq!(seq1, seq2, "same (account, version) collapses to one event");
    assert_eq!(store.get_events_since(0, 10).await.unwrap().len(), 1);

    // A later freeze of the same account (a new version bump) is not deduped away.
    let frozen_v4 = LedgerEvent {
        seq: 0,
        timestamp: 2000,
        kind: LedgerEventKind::AccountFrozen {
            account_id: AccountId::new(7),
            version: 4,
        },
    };
    let seq3 = store.append_event(&frozen_v4).await.unwrap();
    assert_ne!(seq3, seq1);
    assert_eq!(store.get_events_since(0, 10).await.unwrap().len(), 2);
}

// ---------------------------------------------------------------------------
// TransferStore tests
// ---------------------------------------------------------------------------

/// Commit a transfer and retrieve it by id.
pub async fn commit_and_get_transfer(store: &(impl Store + 'static)) {
    let (envelope, tid) = make_envelope();
    commit_record(store, envelope, tid, 1000).await;

    let got = store.get_transfer(&tid).await.unwrap();
    assert!(got.is_some());
    assert_eq!(got.unwrap().receipt.transfer_id, tid);
}

/// Get non-existent transfer returns None.
pub async fn get_missing_transfer(store: &(impl Store + 'static)) {
    let got = store.get_transfer(&TransferId([0; 32])).await.unwrap();
    assert!(got.is_none());
}

/// Query transfers by account.
pub async fn get_transfers_for_account(store: &(impl Store + 'static)) {
    let (envelope, tid) = make_envelope();
    commit_record(store, envelope, tid, 1000).await;

    let records = store.get_transfers_for_account(1, None).await.unwrap();
    assert_eq!(records.len(), 1);

    let empty = store.get_transfers_for_account(999, None).await.unwrap();
    assert!(empty.is_empty());
}

/// Verify that created_at roundtrips through commit/retrieve.
pub async fn commit_preserves_created_at(store: &(impl Store + 'static)) {
    let (envelope, tid) = make_envelope();
    commit_record(store, envelope, tid, 1718000000000).await;

    let got = store.get_transfer(&tid).await.unwrap().unwrap();
    assert_eq!(got.created_at, 1718000000000);
}

// ---------------------------------------------------------------------------
// TransferQuery tests
// ---------------------------------------------------------------------------

/// Query transfers by date range.
pub async fn query_transfers_by_date_range(store: &(impl Store + 'static)) {
    let (e1, t1) = make_envelope();
    commit_record(store, e1, t1, 1000).await;

    let (e2, t2) = make_envelope_with_book(BookId(1));
    commit_record(store, e2, t2, 2000).await;

    let page = store
        .query_transfers(&TransferQuery {
            account: Some(1),
            sub: None,
            from_ts: Some(1500),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].created_at, 2000);
}

/// Query transfers with pagination.
pub async fn query_transfers_pagination(store: &(impl Store + 'static)) {
    // Store 3 transfers with different timestamps.
    for i in 0..3u8 {
        let mut tid_bytes = [0u8; 32];
        tid_bytes[0] = i + 10;
        let (envelope, _) = make_envelope();
        let tid = TransferId(tid_bytes);
        commit_record(store, envelope, tid, (i as i64 + 1) * 1000).await;
    }

    let page = store
        .query_transfers(&TransferQuery {
            account: Some(1),
            sub: None,
            limit: Some(2),
            offset: Some(0),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.total, 3);

    let page2 = store
        .query_transfers(&TransferQuery {
            account: Some(1),
            sub: None,
            limit: Some(2),
            offset: Some(2),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page2.items.len(), 1);
    assert_eq!(page2.total, 3);
}

/// Query transfers by book.
pub async fn query_transfers_by_book(store: &(impl Store + 'static)) {
    let (e1, t1) = make_envelope(); // book = 0
    commit_record(store, e1, t1, 1000).await;

    let (e2, t2) = make_envelope_with_book(BookId(5));
    commit_record(store, e2, t2, 2000).await;

    let page = store
        .query_transfers(&TransferQuery {
            account: Some(1),
            sub: None,
            book: Some(BookId(5)),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].envelope.book(), BookId(5));
}

/// An `account == None` query is a store-wide scan on every backend: it returns
/// all transfers regardless of participation, and the time-window/book filters
/// still apply. This pins the account-optional contract that used to diverge
/// (in-memory errored, SQL scanned).
pub async fn query_transfers_store_wide(store: &(impl Store + 'static)) {
    let (e1, t1) = make_envelope_with_book(BookId(1));
    commit_record(store, e1, t1, 1000).await;

    let (e2, t2) = make_envelope_with_book(BookId(2));
    commit_record(store, e2, t2, 2000).await;

    // No account filter: both transfers come back, newest bound honored.
    let page = store
        .query_transfers(&TransferQuery::default())
        .await
        .unwrap();
    assert_eq!(page.total, 2);

    // The shared book filter still narrows a store-wide scan.
    let page = store
        .query_transfers(&TransferQuery {
            book: Some(BookId(2)),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].created_at, 2000);
}

// ---------------------------------------------------------------------------
// CommitStore (atomic commit) tests
// ---------------------------------------------------------------------------

fn committed_event(tid: TransferId) -> LedgerEvent {
    LedgerEvent {
        seq: 0,
        timestamp: 1000,
        kind: LedgerEventKind::TransferCommitted { transfer_id: tid },
    }
}

/// An atomic commit with no consumed postings creates the new ones, stores and
/// indexes the transfer, appends the event, and returns `Committed`.
pub async fn commit_atomic_creates_and_returns_receipt(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    store
        .create_account(make_account(99, AccountFlags::empty()))
        .await
        .unwrap();
    let (envelope, tid) = make_envelope();
    let create = vec![
        make_posting(tid.0, 0, 1, 1, 100),
        make_posting(tid.0, 1, 99, 1, -100),
    ];
    let involved = [AccountId::new(1), AccountId::new(99)];
    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: &create,
            record: TransferRecord {
                envelope,
                receipt: Receipt { transfer_id: tid },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &involved,
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert!(matches!(outcome, CommitOutcome::Committed(_)));
    assert_eq!(state_of(store, create[0].id).await, PostingState::Live);
    assert!(store.get_transfer(&tid).await.unwrap().is_some());
    assert_eq!(
        store
            .get_transfers_for_account(1, None)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.get_events_since(0, 10).await.unwrap().len(), 1);
}

/// A commit of the same transfer id twice is idempotent. The second call
/// returns `AlreadyCommitted`, and creates no duplicate posting, transfer or
/// event.
pub async fn commit_atomic_idempotent(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    store
        .create_account(make_account(99, AccountFlags::empty()))
        .await
        .unwrap();
    let (envelope, tid) = make_envelope();
    let create = vec![
        make_posting(tid.0, 0, 1, 1, 100),
        make_posting(tid.0, 1, 99, 1, -100),
    ];
    let involved = [AccountId::new(1), AccountId::new(99)];
    let req = || CommitRequest {
        transfer_id: tid,
        consume: &[],
        create: &create,
        record: TransferRecord {
            envelope: envelope.clone(),
            receipt: Receipt { transfer_id: tid },
            created_at: 1000,
            canonical_version: None,
        },
        involved: &involved,
        event: committed_event(tid),
    };
    assert!(matches!(
        store.commit_envelope(req()).await.unwrap(),
        CommitOutcome::Committed(_)
    ));
    assert!(matches!(
        store.commit_envelope(req()).await.unwrap(),
        CommitOutcome::AlreadyCommitted(_)
    ));
    assert_eq!(store.get_events_since(0, 10).await.unwrap().len(), 1);
}

/// A consumed posting already spent by a prior commit is refused with
/// `DoubleSpend`, and the second commit applies nothing.
pub async fn commit_atomic_double_spend_rejects_and_applies_nothing(
    store: &(impl Store + 'static),
) {
    for id in [1, 2] {
        store
            .create_account(make_account(id, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
            .await
            .unwrap();
    }
    let funded = make_posting([1; 32], 0, 1, 1, 100);
    seed_live(store, 0, std::slice::from_ref(&funded)).await;

    let commit = |tid: TransferId| {
        let created = make_posting(tid.0, 0, 2, 1, 100);
        (tid, created)
    };
    let (tid1, created1) = commit(TransferId([0xC1; 32]));
    let involved = [AccountId::new(1), AccountId::new(2)];
    let first = store
        .commit_envelope(CommitRequest {
            transfer_id: tid1,
            consume: &[funded.id],
            create: std::slice::from_ref(&created1),
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().consumes(vec![funded.id]).build(),
                receipt: Receipt { transfer_id: tid1 },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &involved,
            event: committed_event(tid1),
        })
        .await
        .unwrap();
    assert!(matches!(first, CommitOutcome::Committed(_)));

    let (tid2, created2) = commit(TransferId([0xC2; 32]));
    let second = store
        .commit_envelope(CommitRequest {
            transfer_id: tid2,
            consume: &[funded.id],
            create: std::slice::from_ref(&created2),
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().consumes(vec![funded.id]).build(),
                receipt: Receipt { transfer_id: tid2 },
                created_at: 2000,
                canonical_version: None,
            },
            involved: &involved,
            event: committed_event(tid2),
        })
        .await
        .unwrap();
    assert_eq!(
        second,
        CommitOutcome::Rejected(CommitRejection::DoubleSpend(funded.id))
    );
    assert!(store.get_transfer(&tid2).await.unwrap().is_none());
    assert_eq!(state_of(store, created2.id).await, PostingState::Missing);
}

/// A commit that touches a frozen account is rejected, and nothing is applied.
pub async fn commit_atomic_rejects_frozen(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::FROZEN))
        .await
        .unwrap();
    let tid = TransferId([0xF1; 32]);
    let create = make_posting(tid.0, 0, 1, 1, 100);
    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: std::slice::from_ref(&create),
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().build(),
                receipt: Receipt { transfer_id: tid },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &[AccountId::new(1)],
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert_eq!(
        outcome,
        CommitOutcome::Rejected(CommitRejection::AccountFrozen(AccountId::new(1)))
    );
    assert!(store.get_transfer(&tid).await.unwrap().is_none());
    assert_eq!(state_of(store, create.id).await, PostingState::Missing);
}

/// A commit that touches a closed account is rejected, and nothing is applied.
pub async fn commit_atomic_rejects_closed(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::CLOSED))
        .await
        .unwrap();
    let tid = TransferId([0xC0; 32]);
    let create = make_posting(tid.0, 0, 1, 1, 100);
    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: std::slice::from_ref(&create),
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().build(),
                receipt: Receipt { transfer_id: tid },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &[AccountId::new(1)],
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert_eq!(
        outcome,
        CommitOutcome::Rejected(CommitRejection::AccountClosed(AccountId::new(1)))
    );
    assert!(store.get_transfer(&tid).await.unwrap().is_none());
}

/// The overdraft floor is strict inside the commit. A projected negative
/// balance on an account that forbids overdraft is rejected, and nothing is
/// applied.
pub async fn commit_atomic_rejects_overdraft(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    let tid = TransferId([0x0D; 32]);
    // A debit leg on an overdraft-forbidding account drives its projected
    // balance below zero; the store must refuse it.
    let create = make_posting(tid.0, 0, 1, 1, -30);
    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: std::slice::from_ref(&create),
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().build(),
                receipt: Receipt { transfer_id: tid },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &[AccountId::new(1)],
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        CommitOutcome::Rejected(CommitRejection::OverdraftExceeded {
            account,
            projected,
            ..
        }) if account == AccountId::new(1) && projected == Cent::from(-30)
    ));
    assert!(store.get_transfer(&tid).await.unwrap().is_none());
    assert_eq!(state_of(store, create.id).await, PostingState::Missing);
}

/// The balance ceiling is strict inside the commit, and it is the mirror of the
/// floor above. A projected positive balance on an account that forbids a
/// surplus is rejected, and nothing is applied.
pub async fn commit_atomic_rejects_surplus(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT))
        .await
        .unwrap();
    let tid = TransferId([0x1E; 32]);
    let create = make_posting(tid.0, 0, 1, 1, 30);
    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: std::slice::from_ref(&create),
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().build(),
                receipt: Receipt { transfer_id: tid },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &[AccountId::new(1)],
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        CommitOutcome::Rejected(CommitRejection::SurplusExceeded {
            account,
            projected,
            ..
        }) if account == AccountId::new(1) && projected == Cent::from(30)
    ));
    assert!(store.get_transfer(&tid).await.unwrap().is_none());
    assert_eq!(state_of(store, create.id).await, PostingState::Missing);
}

/// The clearing rule is re-checked inside the commit transaction, like the
/// floor and the ceiling. A snapshot-time validation cannot be the only guard:
/// a concurrent entry could leave value behind between the read and the apply.
pub async fn commit_atomic_rejects_an_uncleared_balance(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::BALANCE_MUST_NET_TO_ZERO))
        .await
        .unwrap();
    let tid = TransferId([0x2F; 32]);
    let create = make_posting(tid.0, 0, 1, 1, 30);
    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: std::slice::from_ref(&create),
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().build(),
                receipt: Receipt { transfer_id: tid },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &[AccountId::new(1)],
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        CommitOutcome::Rejected(CommitRejection::NotCleared {
            account,
            projected,
            ..
        }) if account == AccountId::new(1) && projected == Cent::from(30)
    ));
    assert!(store.get_transfer(&tid).await.unwrap().is_none());
    assert_eq!(state_of(store, create.id).await, PostingState::Missing);
}

/// Value passes through a clearing account inside one entry. A credit in and a
/// debit out net to zero, so the same transfer that fills it empties it and the
/// guard stays quiet.
pub async fn commit_atomic_lets_value_pass_through_a_clearing_account(
    store: &(impl Store + 'static),
) {
    store
        .create_account(make_account(1, AccountFlags::BALANCE_MUST_NET_TO_ZERO))
        .await
        .unwrap();
    // A balance answers in an asset, so the read below needs the registry row.
    store.create_asset(seed_asset(1)).await.unwrap();
    let tid = TransferId([0x3F; 32]);
    let create = [
        make_posting(tid.0, 0, 1, 1, 30),
        make_posting(tid.0, 1, 1, 1, -30),
    ];
    let outcome = store
        .commit_envelope(CommitRequest {
            transfer_id: tid,
            consume: &[],
            create: &create,
            record: TransferRecord {
                envelope: EnvelopeBuilder::new().build(),
                receipt: Receipt { transfer_id: tid },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &[AccountId::new(1)],
            event: committed_event(tid),
        })
        .await
        .unwrap();
    assert!(matches!(outcome, CommitOutcome::Committed(_)));
    assert_eq!(
        store
            .live_balance(&AccountId::new(1), &AssetId::new(1))
            .await
            .unwrap(),
        money(1, 0)
    );
}

// ---------------------------------------------------------------------------
// LedgerTx (the transaction a commit runs in) tests
// ---------------------------------------------------------------------------

/// Dropping a handle without a commit puts back everything it changed.
///
/// The sequence rejects a transfer part way through and relies on exactly
/// this: a rejection leaves nothing behind. A store with no rollback of its
/// own has to make that true some other way. So the contract is tested here,
/// and not left to the backend.
pub async fn tx_rolls_back_on_drop(store: &(impl Store + 'static)) {
    store
        .create_account(seed_account(AccountId::new(1)))
        .await
        .unwrap();
    store.create_asset(seed_asset(1)).await.unwrap();
    let funded = make_posting([0xD0; 32], 0, 1, 1, 100);
    seed_live(store, 10, std::slice::from_ref(&funded)).await;

    let created = make_posting([0xD1; 32], 0, 1, 1, 40);
    {
        let mut tx = store.begin().await.unwrap();
        let spent = tx.spend_live(&[funded.id]).await.unwrap();
        assert_eq!(spent.len(), 1);
        tx.create_postings(std::slice::from_ref(&created))
            .await
            .unwrap();
        // Dropped with no commit.
    }

    assert_eq!(state_of(store, funded.id).await, PostingState::Live);
    assert_eq!(state_of(store, created.id).await, PostingState::Missing);
}

/// A committed handle keeps its writes.
pub async fn tx_commit_persists_its_writes(store: &(impl Store + 'static)) {
    store
        .create_account(seed_account(AccountId::new(1)))
        .await
        .unwrap();
    store.create_asset(seed_asset(1)).await.unwrap();

    let created = make_posting([0xD2; 32], 0, 1, 1, 70);
    {
        let mut tx = store.begin().await.unwrap();
        tx.create_postings(std::slice::from_ref(&created))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    assert_eq!(state_of(store, created.id).await, PostingState::Live);
}

/// A spend reports the rows it actually took, and nothing else. That set is
/// the single-winner claim the sequence reads a double spend from. An id that
/// was never live must be absent from it, and never counted in silence.
pub async fn tx_spend_live_reports_only_what_it_took(store: &(impl Store + 'static)) {
    store
        .create_account(seed_account(AccountId::new(1)))
        .await
        .unwrap();
    store.create_asset(seed_asset(1)).await.unwrap();
    let live = make_posting([0xD3; 32], 0, 1, 1, 100);
    seed_live(store, 11, std::slice::from_ref(&live)).await;
    let never = make_posting([0xD4; 32], 0, 1, 1, 50);

    let mut tx = store.begin().await.unwrap();
    let spent = tx.spend_live(&[live.id, never.id]).await.unwrap();
    drop(tx);

    assert_eq!(spent.len(), 1);
    assert_eq!(spent[0].id, live.id);
    assert_eq!(spent[0].owner, AccountId::new(1));
    assert_eq!(spent[0].asset, AssetId::new(1));
}

/// A balance read inside the transaction sees the writes of that same
/// transaction. The sequence checks the floor after it applies the spends and
/// the creates. A backend that reported the committed balance instead would
/// approve an overdraft.
pub async fn tx_live_balance_sees_its_own_writes(store: &(impl Store + 'static)) {
    store
        .create_account(seed_account(AccountId::new(1)))
        .await
        .unwrap();
    store.create_asset(seed_asset(1)).await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let before = tx
        .live_balance(&AccountId::new(1), &AssetId::new(1))
        .await
        .unwrap();
    tx.create_postings(&[make_posting([0xD5; 32], 0, 1, 1, 90)])
        .await
        .unwrap();
    let after = tx
        .live_balance(&AccountId::new(1), &AssetId::new(1))
        .await
        .unwrap();
    drop(tx);

    assert_eq!(before, Cent::from(0));
    assert_eq!(after, Cent::from(90));
}

/// The lock a transaction takes on an account reports its head version, which
/// is the version every guard of the sequence reads.
pub async fn tx_lock_account_reports_the_head(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();

    let mut tx = store.begin().await.unwrap();
    let locked = tx.lock_account(&AccountId::new(1)).await.unwrap();
    let absent = tx.lock_account(&AccountId::new(404)).await.unwrap();
    drop(tx);

    let locked = locked.expect("account 1 was created");
    assert_eq!(locked.version, 1);
    assert!(locked.forbids_overdraft());
    assert!(absent.is_none(), "an unknown account must not resolve");
}

/// The set form answers in input order, with a hole where an account is
/// absent. So the sequence can name the id that is missing, and it guesses at
/// none.
pub async fn tx_lock_accounts_answers_in_input_order(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
        .await
        .unwrap();
    store
        .create_account(make_account(2, AccountFlags::empty()))
        .await
        .unwrap();

    let ids = [AccountId::new(2), AccountId::new(404), AccountId::new(1)];
    let mut tx = store.begin().await.unwrap();
    let locked = tx.lock_accounts(&ids).await.unwrap();
    drop(tx);

    assert_eq!(locked.len(), ids.len());
    assert_eq!(locked[0].as_ref().map(|a| a.id), Some(AccountId::new(2)));
    assert!(locked[1].is_none(), "an unknown account must not resolve");
    let first = locked[2].as_ref().expect("account 1 was created");
    assert_eq!(first.id, AccountId::new(1));
    assert!(first.forbids_overdraft());
}

/// The set form inside the transaction sees that transaction's own writes,
/// like the single read, and reports zero for a key with no live posting. The
/// sequence reads every bounded key through it after it applies the postings.
/// A backend that answered from the committed state would approve an
/// overdraft.
pub async fn tx_live_balances_see_their_own_writes(store: &(impl Store + 'static)) {
    store
        .create_account(seed_account(AccountId::new(1)))
        .await
        .unwrap();
    for id in [1, 2] {
        store.create_asset(seed_asset(id)).await.unwrap();
    }

    let keys = [
        (AccountId::new(1), AssetId::new(1)),
        (AccountId::new(1), AssetId::new(2)),
    ];
    let mut tx = store.begin().await.unwrap();
    tx.create_postings(&[make_posting([0xD6; 32], 0, 1, 1, 90)])
        .await
        .unwrap();
    let balances = tx.live_balances(&keys).await.unwrap();
    drop(tx);

    assert_eq!(balances, vec![Cent::from(90), Cent::from(0)]);
}

// ---------------------------------------------------------------------------
// CommitStore (atomic batch) tests
// ---------------------------------------------------------------------------

/// The owned parts a [`CommitRequest`] borrows from, so a test can hold a
/// whole batch of requests alive at once.
///
/// `involved` covers the owners of the consumed postings as well as the
/// created ones. That set is what the freeze, close and balance guards walk.
struct BatchLeg {
    transfer_id: TransferId,
    consume: Vec<PostingId>,
    create: Vec<Posting>,
    involved: Vec<AccountId>,
}

impl BatchLeg {
    fn new(transfer_id: TransferId, consume: &[Posting], create: Vec<Posting>) -> Self {
        let mut involved: Vec<AccountId> = create.iter().map(|p| p.owner).collect();
        involved.extend(consume.iter().map(|p| p.owner));
        involved.sort();
        involved.dedup();
        Self {
            transfer_id,
            consume: consume.iter().map(|p| p.id).collect(),
            create,
            involved,
        }
    }

    fn request(&self) -> CommitRequest<'_> {
        let envelope = EnvelopeBuilder::new()
            .consumes(self.consume.clone())
            .creates(
                self.create
                    .iter()
                    .map(|p| NewPosting::new(p.owner, p.side, p.amount.clone()))
                    .collect(),
            )
            .build();
        CommitRequest {
            transfer_id: self.transfer_id,
            consume: &self.consume,
            create: &self.create,
            record: TransferRecord {
                envelope,
                receipt: Receipt {
                    transfer_id: self.transfer_id,
                },
                created_at: 1000,
                canonical_version: None,
            },
            involved: &self.involved,
            event: committed_event(self.transfer_id),
        }
    }
}

/// Create the accounts a batch names, since the freeze and close guard refuses
/// an unknown account, and register the assets its postings name.
async fn seed_batch_accounts(
    store: &(impl Store + 'static),
    accounts: &[(i64, AccountFlags)],
    assets: &[u32],
) {
    for (id, flags) in accounts {
        store
            .create_account(make_account(*id, *flags))
            .await
            .unwrap();
    }
    for asset in assets {
        store.create_asset(seed_asset(*asset)).await.unwrap();
    }
}

/// Every request of a batch applies, in the order given.
pub async fn commit_batch_applies_every_request(store: &(impl Store + 'static)) {
    seed_batch_accounts(
        store,
        &[
            (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (99, AccountFlags::empty()),
        ],
        &[1],
    )
    .await;

    let tid1 = TransferId([0xB1; 32]);
    let tid2 = TransferId([0xB2; 32]);
    let legs = [
        BatchLeg::new(
            tid1,
            &[],
            vec![
                make_posting(tid1.0, 0, 1, 1, 100),
                make_posting(tid1.0, 1, 99, 1, -100),
            ],
        ),
        BatchLeg::new(
            tid2,
            &[],
            vec![
                make_posting(tid2.0, 0, 2, 1, 70),
                make_posting(tid2.0, 1, 99, 1, -70),
            ],
        ),
    ];

    let outcome = store
        .commit_batch(legs.iter().map(BatchLeg::request).collect())
        .await
        .unwrap();
    assert_eq!(
        outcome,
        BatchOutcome::Committed(vec![
            Receipt { transfer_id: tid1 },
            Receipt { transfer_id: tid2 },
        ])
    );
    assert!(store.get_transfer(&tid1).await.unwrap().is_some());
    assert!(store.get_transfer(&tid2).await.unwrap().is_some());
}

/// The reason a batch exists: request 2 spends the posting request 1 created,
/// through an account that forbids overdraft and held nothing before the batch.
/// Neither transfer can be the other's movement, and no commit lands between
/// them.
pub async fn commit_batch_chains_a_funded_account(store: &(impl Store + 'static)) {
    seed_batch_accounts(
        store,
        &[
            (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (99, AccountFlags::empty()),
        ],
        &[1],
    )
    .await;

    let tid1 = TransferId([0xC5; 32]);
    let tid2 = TransferId([0xC6; 32]);
    let funding = make_posting(tid1.0, 0, 1, 1, 100);
    let spend = make_posting(tid2.0, 0, 2, 1, 100);
    let legs = [
        BatchLeg::new(
            tid1,
            &[],
            vec![funding.clone(), make_posting(tid1.0, 1, 99, 1, -100)],
        ),
        BatchLeg::new(tid2, std::slice::from_ref(&funding), vec![spend.clone()]),
    ];

    let outcome = store
        .commit_batch(legs.iter().map(BatchLeg::request).collect())
        .await
        .unwrap();
    assert!(
        matches!(outcome, BatchOutcome::Committed(ref r) if r.len() == 2),
        "batch did not commit: {outcome:?}"
    );

    // The funding posting was created and spent inside one transaction, so it
    // is a spent record and the account that passed it through holds nothing.
    assert_eq!(state_of(store, funding.id).await, PostingState::Spent);
    assert_eq!(state_of(store, spend.id).await, PostingState::Live);
    assert!(
        store
            .get_postings_by_account(1, None, Some(&AssetId::new(1)), PostingFilter::Live)
            .await
            .unwrap()
            .is_empty()
    );
}

/// A guard that refuses one request discards the whole batch, the requests
/// before it included.
pub async fn commit_batch_rejection_applies_nothing(store: &(impl Store + 'static)) {
    seed_batch_accounts(
        store,
        &[
            (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (99, AccountFlags::empty()),
        ],
        &[1],
    )
    .await;

    let tid1 = TransferId([0xB5; 32]);
    let tid2 = TransferId([0xB6; 32]);
    let created = make_posting(tid1.0, 0, 1, 1, 100);
    // Never live, so the double-spend guard refuses the second request.
    let phantom = make_posting([0xEE; 32], 0, 1, 1, 50);
    let legs = [
        BatchLeg::new(
            tid1,
            &[],
            vec![created.clone(), make_posting(tid1.0, 1, 99, 1, -100)],
        ),
        BatchLeg::new(
            tid2,
            std::slice::from_ref(&phantom),
            vec![make_posting(tid2.0, 0, 2, 1, 50)],
        ),
    ];

    let outcome = store
        .commit_batch(legs.iter().map(BatchLeg::request).collect())
        .await
        .unwrap();
    assert_eq!(
        outcome,
        BatchOutcome::Rejected {
            index: 1,
            reason: CommitRejection::DoubleSpend(phantom.id),
        }
    );
    assert!(store.get_transfer(&tid1).await.unwrap().is_none());
    assert!(store.get_transfer(&tid2).await.unwrap().is_none());
    assert_eq!(state_of(store, created.id).await, PostingState::Missing);
}

/// Two requests of one batch that consume the same posting: the second is a
/// double spend inside the batch, and the batch applies nothing.
pub async fn commit_batch_consuming_one_posting_twice_is_rejected(store: &(impl Store + 'static)) {
    seed_batch_accounts(
        store,
        &[
            (1, AccountFlags::empty()),
            (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
        ],
        &[1],
    )
    .await;
    let funded = make_posting([0xA7; 32], 0, 1, 1, 100);
    seed_live(store, 7, std::slice::from_ref(&funded)).await;

    let tid1 = TransferId([0xB7; 32]);
    let tid2 = TransferId([0xB8; 32]);
    let legs = [
        BatchLeg::new(
            tid1,
            std::slice::from_ref(&funded),
            vec![make_posting(tid1.0, 0, 2, 1, 100)],
        ),
        BatchLeg::new(
            tid2,
            std::slice::from_ref(&funded),
            vec![make_posting(tid2.0, 0, 2, 1, 100)],
        ),
    ];

    let outcome = store
        .commit_batch(legs.iter().map(BatchLeg::request).collect())
        .await
        .unwrap();
    assert_eq!(
        outcome,
        BatchOutcome::Rejected {
            index: 1,
            reason: CommitRejection::DoubleSpend(funded.id),
        }
    );
    assert!(store.get_transfer(&tid1).await.unwrap().is_none());
    assert_eq!(state_of(store, funded.id).await, PostingState::Live);
}

/// A replayed batch reports every request as already committed and moves no
/// value. This is the retry after a lost response.
pub async fn commit_batch_replay_moves_no_value(store: &(impl Store + 'static)) {
    seed_batch_accounts(
        store,
        &[
            (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (99, AccountFlags::empty()),
        ],
        &[1],
    )
    .await;

    let tid = TransferId([0xB9; 32]);
    let created = make_posting(tid.0, 0, 1, 1, 100);
    let legs = [BatchLeg::new(
        tid,
        &[],
        vec![created.clone(), make_posting(tid.0, 1, 99, 1, -100)],
    )];

    let first = store
        .commit_batch(legs.iter().map(BatchLeg::request).collect())
        .await
        .unwrap();
    assert!(matches!(first, BatchOutcome::Committed(_)));

    let second = store
        .commit_batch(legs.iter().map(BatchLeg::request).collect())
        .await
        .unwrap();
    assert_eq!(
        second,
        BatchOutcome::AlreadyCommitted(vec![Receipt { transfer_id: tid }])
    );
    assert_eq!(state_of(store, created.id).await, PostingState::Live);
    assert_eq!(
        store
            .get_postings_by_account(1, None, Some(&AssetId::new(1)), PostingFilter::Live)
            .await
            .unwrap()
            .len(),
        1
    );
}

/// A batch where some requests are committed and some are not describes no
/// single state to reach, so it is refused and applies nothing. An atomic batch
/// cannot produce that state itself: one transfer was committed on its own.
pub async fn commit_batch_partial_replay_is_refused(store: &(impl Store + 'static)) {
    seed_batch_accounts(
        store,
        &[
            (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (99, AccountFlags::empty()),
        ],
        &[1],
    )
    .await;

    let tid1 = TransferId([0xBA; 32]);
    let tid2 = TransferId([0xBB; 32]);
    let legs = [
        BatchLeg::new(
            tid1,
            &[],
            vec![
                make_posting(tid1.0, 0, 1, 1, 100),
                make_posting(tid1.0, 1, 99, 1, -100),
            ],
        ),
        BatchLeg::new(
            tid2,
            &[],
            vec![
                make_posting(tid2.0, 0, 2, 1, 40),
                make_posting(tid2.0, 1, 99, 1, -40),
            ],
        ),
    ];

    let alone = store.commit_envelope(legs[0].request()).await.unwrap();
    assert!(matches!(alone, CommitOutcome::Committed(_)));

    let outcome = store
        .commit_batch(legs.iter().map(BatchLeg::request).collect())
        .await
        .unwrap();
    assert_eq!(outcome, BatchOutcome::PartialReplay { already: vec![0] });
    assert!(store.get_transfer(&tid2).await.unwrap().is_none());
}

/// An atomic transition appends the version and its event.
pub async fn commit_transition_applies(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::empty()))
        .await
        .unwrap();
    let mut next = make_account(1, AccountFlags::FROZEN);
    next.version = 2;
    let event = LedgerEvent {
        seq: 0,
        timestamp: 1000,
        kind: LedgerEventKind::AccountFrozen {
            account_id: AccountId::new(1),
            version: 2,
        },
    };
    assert_eq!(
        store.commit_transition(next, event).await.unwrap(),
        TransitionOutcome::Applied
    );
    let account = store.get_account(&AccountId::new(1)).await.unwrap();
    assert_eq!(account.version, 2);
    assert!(account.is_frozen());
    assert_eq!(store.get_events_since(0, 10).await.unwrap().len(), 1);
}

/// A replay of a transition that is already applied is idempotent. It gives
/// `AlreadyApplied`, no second version and no duplicate event.
pub async fn commit_transition_idempotent_replay(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::empty()))
        .await
        .unwrap();
    let mut next = make_account(1, AccountFlags::FROZEN);
    next.version = 2;
    let event = LedgerEvent {
        seq: 0,
        timestamp: 1000,
        kind: LedgerEventKind::AccountFrozen {
            account_id: AccountId::new(1),
            version: 2,
        },
    };
    store
        .commit_transition(next.clone(), event.clone())
        .await
        .unwrap();
    assert_eq!(
        store.commit_transition(next, event).await.unwrap(),
        TransitionOutcome::AlreadyApplied
    );
    assert_eq!(
        store.get_account(&AccountId::new(1)).await.unwrap().version,
        2
    );
    assert_eq!(store.get_events_since(0, 10).await.unwrap().len(), 1);
}

/// A replayed version keeps the flags the first write stored: the second call
/// reports `AlreadyApplied` and overwrites nothing.
pub async fn commit_transition_replay_keeps_stored_version(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::empty()))
        .await
        .unwrap();
    let mut frozen = make_account(1, AccountFlags::FROZEN);
    frozen.version = 2;
    store
        .commit_transition(
            frozen,
            LedgerEvent {
                seq: 0,
                timestamp: 1000,
                kind: LedgerEventKind::AccountFrozen {
                    account_id: AccountId::new(1),
                    version: 2,
                },
            },
        )
        .await
        .unwrap();

    let mut closed = make_account(1, AccountFlags::CLOSED);
    closed.version = 2;
    assert_eq!(
        store
            .commit_transition(
                closed,
                LedgerEvent {
                    seq: 0,
                    timestamp: 2000,
                    kind: LedgerEventKind::AccountClosed {
                        account_id: AccountId::new(1),
                        version: 2,
                    },
                },
            )
            .await
            .unwrap(),
        TransitionOutcome::AlreadyApplied
    );

    let history = store.get_account_history(&AccountId::new(1)).await.unwrap();
    assert_eq!(history.len(), 2);
    assert!(history[1].is_frozen());
    assert!(!history[1].is_closed());
}

/// A transition that skips a version (a gap) is a `VersionConflict`.
pub async fn commit_transition_version_conflict(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::empty()))
        .await
        .unwrap();
    let mut next = make_account(1, AccountFlags::FROZEN);
    next.version = 3;
    let event = LedgerEvent {
        seq: 0,
        timestamp: 1000,
        kind: LedgerEventKind::AccountFrozen {
            account_id: AccountId::new(1),
            version: 3,
        },
    };
    assert_eq!(
        store.commit_transition(next, event).await.unwrap(),
        TransitionOutcome::Rejected(TransitionRejection::VersionConflict {
            account: AccountId::new(1),
            expected: 3,
        })
    );
}

/// A version append carries the metadata of the account it writes, and the
/// earlier version keeps its own. A backend that stored the metadata once per
/// account rather than once per version would pass every flag test above and
/// fail this one.
pub async fn commit_transition_carries_metadata(store: &(impl Store + 'static)) {
    let mut first = make_account(1, AccountFlags::empty());
    first.metadata.insert("k".to_string(), b"v1".to_vec());
    store.create_account(first).await.unwrap();

    let mut next = make_account(1, AccountFlags::empty());
    next.version = 2;
    next.metadata.insert("k".to_string(), b"v2".to_vec());
    assert_eq!(
        store
            .commit_transition(
                next,
                LedgerEvent {
                    seq: 0,
                    timestamp: 1000,
                    kind: LedgerEventKind::AccountMetadataChanged {
                        account_id: AccountId::new(1),
                        version: 2,
                    },
                },
            )
            .await
            .unwrap(),
        TransitionOutcome::Applied
    );

    let head = store.get_account(&AccountId::new(1)).await.unwrap();
    assert_eq!(head.metadata.get("k").map(Vec::as_slice), Some(&b"v2"[..]));

    let history = store.get_account_history(&AccountId::new(1)).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(
        history[0].metadata.get("k").map(Vec::as_slice),
        Some(&b"v1"[..])
    );
    assert_eq!(
        history[1].metadata.get("k").map(Vec::as_slice),
        Some(&b"v2"[..])
    );
}

/// A transition on a closed account is rejected with `AlreadyClosed`.
pub async fn commit_transition_rejects_closed(store: &(impl Store + 'static)) {
    store
        .create_account(make_account(1, AccountFlags::empty()))
        .await
        .unwrap();
    let mut closed = make_account(1, AccountFlags::CLOSED);
    closed.version = 2;
    store
        .commit_transition(
            closed,
            LedgerEvent {
                seq: 0,
                timestamp: 1000,
                kind: LedgerEventKind::AccountClosed {
                    account_id: AccountId::new(1),
                    version: 2,
                },
            },
        )
        .await
        .unwrap();

    let mut next = make_account(1, AccountFlags::CLOSED | AccountFlags::FROZEN);
    next.version = 3;
    let outcome = store
        .commit_transition(
            next,
            LedgerEvent {
                seq: 0,
                timestamp: 2000,
                kind: LedgerEventKind::AccountFrozen {
                    account_id: AccountId::new(1),
                    version: 3,
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(
        outcome,
        TransitionOutcome::Rejected(TransitionRejection::AlreadyClosed(AccountId::new(1)))
    );
}

// ---------------------------------------------------------------------------
// EventStore tests
// ---------------------------------------------------------------------------

/// Append events and query them back.
pub async fn append_and_query_events(store: &(impl Store + 'static)) {
    let e1 = LedgerEvent {
        seq: 0,
        timestamp: 1000,
        kind: LedgerEventKind::AccountCreated {
            account_id: AccountId::new(1),
        },
    };
    let e2 = LedgerEvent {
        seq: 0,
        timestamp: 2000,
        kind: LedgerEventKind::TransferCommitted {
            transfer_id: TransferId([42; 32]),
        },
    };

    let seq1 = store.append_event(&e1).await.unwrap();
    let seq2 = store.append_event(&e2).await.unwrap();
    assert!(seq2 > seq1);

    let events = store.get_events_since(0, 100).await.unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].seq, seq1);
    assert_eq!(events[1].seq, seq2);
}

/// Events are ordered by sequence number and support cursor-based pagination.
pub async fn events_sequence_ordering(store: &(impl Store + 'static)) {
    for i in 0..5u64 {
        store
            .append_event(&LedgerEvent {
                seq: 0,
                timestamp: (i as i64 + 1) * 1000,
                kind: LedgerEventKind::AccountCreated {
                    account_id: AccountId::new(i as i64 + 1),
                },
            })
            .await
            .unwrap();
    }

    let page1 = store.get_events_since(0, 3).await.unwrap();
    assert_eq!(page1.len(), 3);

    let page2 = store.get_events_since(page1[2].seq, 10).await.unwrap();
    assert_eq!(page2.len(), 2);
}

// ---------------------------------------------------------------------------
// AssetStore
// ---------------------------------------------------------------------------

fn make_asset(id: u32, code: &str, decimals: u8) -> Asset {
    Asset::new(AssetId::new(id), code, "$", decimals)
}

/// An asset for a test that only needs one to exist. The code comes from the id
/// because a code is unique (ADR-0022). A fixed one would collide the moment a
/// test seeds two assets.
fn seed_asset(id: u32) -> Asset {
    make_asset(id, &format!("T{id}"), 2)
}

/// Register an asset and read it back, precision included.
pub async fn create_and_get_asset(store: &(impl Store + 'static)) {
    let asset = make_asset(1, "USD", 2);
    store.create_asset(asset.clone()).await.unwrap();
    let got = store.get_asset(&AssetId::new(1)).await.unwrap();
    assert_eq!(got, asset);
}

/// A register of a known id lands nothing and reports 0. So a caller tells a
/// fresh registration from a repeat, and reads nothing first.
pub async fn create_duplicate_asset_reports_zero(store: &(impl Store + 'static)) {
    let asset = make_asset(1, "USD", 2);
    assert_eq!(store.create_asset(asset.clone()).await.unwrap(), 1);
    assert_eq!(
        store
            .create_asset(make_asset(1, "NOT-USD", 8))
            .await
            .unwrap(),
        0
    );
    assert_eq!(store.get_asset(&AssetId::new(1)).await.unwrap(), asset);
}

/// An unregistered asset is NotFound, which is what makes an amount of it
/// impossible to build rather than silently zero-scaled.
pub async fn get_missing_asset_fails(store: &(impl Store + 'static)) {
    let err = store.get_asset(&AssetId::new(999)).await.unwrap_err();
    assert!(matches!(err, StoreError::NotFound(_)));
}

/// A code is unique, so a by-code read finds the one row or none. It returns an
/// Option rather than NotFound, because the caller usually wants to know
/// whether to register it.
pub async fn get_asset_by_code(store: &(impl Store + 'static)) {
    assert!(store.get_asset_by_code("USD").await.unwrap().is_none());
    let usd = make_asset(1, "USD", 2);
    store.create_asset(usd.clone()).await.unwrap();
    store.create_asset(make_asset(3, "BTC", 8)).await.unwrap();

    assert_eq!(store.get_asset_by_code("USD").await.unwrap(), Some(usd));
    assert_eq!(
        store
            .get_asset_by_code("BTC")
            .await
            .unwrap()
            .map(|a| a.decimals),
        Some(8)
    );
    assert!(store.get_asset_by_code("usd").await.unwrap().is_none());
}

/// List every registered asset.
pub async fn list_assets(store: &(impl Store + 'static)) {
    store.create_asset(make_asset(1, "USD", 2)).await.unwrap();
    store.create_asset(make_asset(3, "BTC", 8)).await.unwrap();
    let mut assets = store.list_assets().await.unwrap();
    assets.sort_by_key(|a| a.id.0);
    assert_eq!(assets.len(), 2);
    assert_eq!(assets[0].code, "USD");
    assert_eq!(assets[0].decimals, 2);
    assert_eq!(assets[1].code, "BTC");
    assert_eq!(assets[1].decimals, 8);
}

// ---------------------------------------------------------------------------
// BookStore
// ---------------------------------------------------------------------------

fn make_book(id: i64, name: &str) -> Book {
    BookBuilder::new(name)
        .id(BookId::new(id))
        .allow_asset(AssetId::new(1))
        .build()
}

/// Create a book and read it back.
pub async fn create_and_get_book(store: &(impl Store + 'static)) {
    let book = make_book(1, "sales");
    store.create_book(book.clone()).await.unwrap();
    let got = store.get_book(&BookId::new(1)).await.unwrap();
    assert_eq!(got, book);
}

/// Duplicate book creation lands nothing and reports 0.
pub async fn create_duplicate_book_reports_zero(store: &(impl Store + 'static)) {
    let book = make_book(1, "sales");
    assert_eq!(store.create_book(book.clone()).await.unwrap(), 1);
    assert_eq!(store.create_book(book).await.unwrap(), 0);
}

/// Get a non-existent book returns NotFound.
pub async fn get_missing_book_fails(store: &(impl Store + 'static)) {
    let err = store.get_book(&BookId::new(999)).await.unwrap_err();
    assert!(matches!(err, StoreError::NotFound(_)));
}

/// List all books.
pub async fn list_books(store: &(impl Store + 'static)) {
    store.create_book(make_book(1, "sales")).await.unwrap();
    store.create_book(make_book(2, "inventory")).await.unwrap();
    let mut books = store.list_books().await.unwrap();
    books.sort_by_key(|b| b.id.0);
    assert_eq!(books.len(), 2);
    assert_eq!(books[0].name, "sales");
    assert_eq!(books[1].name, "inventory");
}

// ---------------------------------------------------------------------------
// BalanceProjectionStore tests
// ---------------------------------------------------------------------------

/// No cache point yet reads back as `None`.
pub async fn balance_projection_absent_is_none(store: &(impl Store + 'static)) {
    let got = store
        .get_closest_balance_projection(&AccountId::new(1), &AssetId::new(1), i64::MAX)
        .await
        .unwrap();
    assert!(got.is_none());
}

/// A cache point for `(account, asset)` with the three amounts and a watermark.
fn cache_point(
    asset: u32,
    balance: i64,
    debit: i64,
    credit: i64,
    watermark: i64,
) -> BalanceCachePoint {
    BalanceCachePoint {
        balance: money(asset, balance),
        debit_total: money(asset, debit),
        credit_total: money(asset, credit),
        watermark,
    }
}

/// An appended cache point round-trips: the balance, both turnover totals and
/// the watermark come back intact and carry a store-minted id.
pub async fn balance_projection_append_and_get_closest(store: &(impl Store + 'static)) {
    store.create_asset(seed_asset(1)).await.unwrap();
    store
        .append_balance_projection(&AccountId::new(1), cache_point(1, 1234, 400, 1634, 500))
        .await
        .unwrap();
    let got = store
        .get_closest_balance_projection(&AccountId::new(1), &AssetId::new(1), i64::MAX)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.account, AccountId::new(1));
    assert_eq!(got.point.balance.asset_id(), AssetId::new(1));
    assert_eq!(got.point.balance, money(1, 1234));
    assert_eq!(got.point.watermark, 500);
}

/// The turnover pair is stored beside the balance and read back with it. The
/// two totals are gross, so neither is the balance and the balance is their
/// difference only when nothing was spent twice over.
pub async fn balance_projection_carries_the_turnover(store: &(impl Store + 'static)) {
    store.create_asset(seed_asset(1)).await.unwrap();
    store
        .append_balance_projection(&AccountId::new(2), cache_point(1, -250, 900, 650, 700))
        .await
        .unwrap();
    let got = store
        .get_closest_balance_projection(&AccountId::new(2), &AssetId::new(1), i64::MAX)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.point.debit_total, money(1, 900));
    assert_eq!(got.point.credit_total, money(1, 650));
    assert_eq!(got.point.debit_total.asset_id(), AssetId::new(1));
    assert_eq!(got.point.credit_total.asset_id(), AssetId::new(1));
}

/// Append-only cache points. `get_closest` returns the freshest one at or
/// before `as_of`, which is the largest watermark, and never one that covers
/// past `as_of`. Ids increase across appends.
pub async fn balance_projection_closest_at_or_before_as_of(store: &(impl Store + 'static)) {
    let acc = AccountId::new(1);
    let asset = AssetId::new(1);
    store.create_asset(seed_asset(1)).await.unwrap();
    store
        .append_balance_projection(&acc, cache_point(1, 100, 0, 100, 200))
        .await
        .unwrap();
    let first = store
        .get_closest_balance_projection(&acc, &asset, i64::MAX)
        .await
        .unwrap()
        .unwrap();

    store
        .append_balance_projection(&acc, cache_point(1, 300, 0, 300, 400))
        .await
        .unwrap();

    // As of a time at/after both, the freshest (watermark 400) is returned.
    let latest = store
        .get_closest_balance_projection(&acc, &asset, 1000)
        .await
        .unwrap()
        .unwrap();
    assert!(
        latest.id > first.id,
        "cache-point id must increase on append"
    );
    assert_eq!(latest.point.balance, money(1, 300));
    assert_eq!(latest.point.watermark, 400);

    // As of a time between them, the watermark-400 point is excluded (it would
    // cover transfers after as_of), so the watermark-200 point is returned.
    let earlier = store
        .get_closest_balance_projection(&acc, &asset, 300)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(earlier.point.balance, money(1, 100));
    assert_eq!(earlier.point.watermark, 200);

    // As of before any cache point, none is returned.
    let none = store
        .get_closest_balance_projection(&acc, &asset, 100)
        .await
        .unwrap();
    assert!(none.is_none());
}

// ---------------------------------------------------------------------------
// Macro
// ---------------------------------------------------------------------------

/// Generate the full Store conformance test suite.
///
/// `$factory` must be an async fn that returns a value which implements
/// [`Store`].
///
/// ```text
/// async fn new_store() -> InMemoryStore { InMemoryStore::new() }
/// kuatia_storage::store_tests!(new_store);
/// ```
#[macro_export]
macro_rules! store_tests {
    ($factory:path) => {
        $crate::store_tests!(@tests $factory,
            // AccountStore
            create_and_get_account,
            create_duplicate_account_reports_zero,
            get_missing_account_fails,
            get_accounts_batch,
            get_account_history,
            list_accounts,
            // PostingStore
            commit_creates_postings,
            get_postings_missing_fails,
            get_postings_by_account_filters,
            get_postings_by_subaccount,
            query_postings_pagination,
            get_posting_states_reflect_membership,
            get_posting_states_batch_preserves_order,
            spent_posting_remains_in_immutable_table,
            page_live_postings_walks_every_account,
            get_postings_by_account_live_filter,
            live_balance_matches_rust_sum,
            live_balances_agree_with_the_single_read,
            live_posting_count_counts_one_account_and_asset,
            commit_folds_a_live_set_into_one_posting,
            commit_indexes_involved_accounts,
            append_event_idempotent,
            append_event_transition_idempotent,
            // TransferStore
            commit_and_get_transfer,
            get_missing_transfer,
            get_transfers_for_account,
            commit_preserves_created_at,
            // TransferQuery
            query_transfers_by_date_range,
            query_transfers_pagination,
            query_transfers_by_book,
            query_transfers_store_wide,
            // CommitStore (atomic commit)
            commit_atomic_creates_and_returns_receipt,
            commit_atomic_idempotent,
            commit_atomic_double_spend_rejects_and_applies_nothing,
            commit_atomic_rejects_frozen,
            commit_atomic_rejects_closed,
            commit_atomic_rejects_overdraft,
        commit_atomic_rejects_surplus,
            commit_atomic_rejects_an_uncleared_balance,
            commit_atomic_lets_value_pass_through_a_clearing_account,
            // CommitStore (atomic batch)
            commit_batch_applies_every_request,
            commit_batch_chains_a_funded_account,
            commit_batch_rejection_applies_nothing,
            commit_batch_consuming_one_posting_twice_is_rejected,
            commit_batch_replay_moves_no_value,
            commit_batch_partial_replay_is_refused,
            commit_transition_applies,
            commit_transition_idempotent_replay,
            commit_transition_replay_keeps_stored_version,
            commit_transition_version_conflict,
            commit_transition_rejects_closed,
            commit_transition_carries_metadata,
            // LedgerTx (the transaction a commit runs in)
            tx_rolls_back_on_drop,
            tx_commit_persists_its_writes,
            tx_spend_live_reports_only_what_it_took,
            tx_live_balance_sees_its_own_writes,
            tx_lock_account_reports_the_head,
            tx_lock_accounts_answers_in_input_order,
            tx_live_balances_see_their_own_writes,
            // EventStore
            append_and_query_events,
            events_sequence_ordering,
            // AssetStore
            create_and_get_asset,
            get_asset_by_code,
            create_duplicate_asset_reports_zero,
            get_missing_asset_fails,
            list_assets,
            // BookStore
            create_and_get_book,
            create_duplicate_book_reports_zero,
            get_missing_book_fails,
            list_books,
            // BalanceProjectionStore
            balance_projection_absent_is_none,
            balance_projection_append_and_get_closest,
            balance_projection_carries_the_turnover,
            balance_projection_closest_at_or_before_as_of,
        );
    };

    (@tests $factory:path, $($test:ident),+ $(,)?) => {
        ::paste::paste! {
            $(
                #[tokio::test]
                async fn [< $test >]() {
                    $crate::store_tests::$test(&$factory().await).await;
                }
            )+
        }
    };
}
