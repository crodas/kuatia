//! A deterministic simulation: fail one step of a commit transaction, then ask
//! the audit walk whether the store still holds what the ledger claimed.
//!
//! ADR-0012 claims that a commit is all-or-nothing, so a crash leaves no
//! half-applied state and the library needs no recovery. Nothing tested that
//! claim. `Ledger::verify` states what a clean store looks like (ADR-0031), so
//! it is the oracle a fault injection needs, and this is the other half of that
//! record.
//!
//! The store below wraps `InMemoryStore` and delegates everything but `begin`.
//! A transaction it hands back counts the steps it runs and returns a
//! `StoreError` at a chosen one. The commit path then abandons the transaction,
//! and `MemTx` rolls back on drop. The test asserts the invariant afterwards.
//!
//! Deterministic, so a failure reproduces from the step number alone. There is
//! no random seed and nothing to re-run with.
//!
//! The same wrapper counts the reads a commit makes, which is the one way to
//! assert how often the ledger talks to the store. A timing benchmark cannot:
//! on a local file a round trip costs little, so a read the ledger should not
//! make at all disappears into the noise of one that it should.

#![allow(missing_docs)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use kuatia::kuatia_storage::events::{EventStore, LedgerEvent};
use kuatia::kuatia_storage::tx::LedgerTx;
use kuatia::prelude::*;
use kuatia::store::{
    AccountStore, AssetStore, BalanceCachePoint, BalanceProjection, BalanceProjectionStore,
    BookStore, CommitStore, Page, PostingQuery, PostingScope, PostingStore, TransferQuery,
    TransferRecord, TransferStore,
};
use kuatia::store_error::StoreError;

/// Steps still to run before the next one fails. `usize::MAX` never fails,
/// which is the mode a fixture is built in. The test keeps its own handle,
/// because `Ledger::new` takes the store by value.
type Countdown = Arc<AtomicUsize>;

/// Fail the transaction step `after` steps from now. The count spans a whole
/// batch, so a batch of transfers can fail on its nth envelope.
fn fail_after(countdown: &Countdown, after: usize) {
    countdown.store(after, Ordering::SeqCst);
}

fn never_fail(countdown: &Countdown) {
    countdown.store(usize::MAX, Ordering::SeqCst);
}

/// How many times a path read each kind of key. A set read counts once however
/// many keys it carries, which is the whole point of counting it.
#[derive(Default)]
struct Reads {
    accounts: AtomicUsize,
    assets: AtomicUsize,
    projections: AtomicUsize,
    postings: AtomicUsize,
}

impl Reads {
    fn bump(counter: &AtomicUsize) {
        counter.fetch_add(1, Ordering::SeqCst);
    }

    fn reset(&self) {
        self.accounts.store(0, Ordering::SeqCst);
        self.assets.store(0, Ordering::SeqCst);
        self.projections.store(0, Ordering::SeqCst);
        self.postings.store(0, Ordering::SeqCst);
    }

    fn accounts(&self) -> usize {
        self.accounts.load(Ordering::SeqCst)
    }

    fn postings(&self) -> usize {
        self.postings.load(Ordering::SeqCst)
    }
}

/// A store that fails one step of the transaction the commit path runs, and
/// counts the reads that reach it on the way.
struct FaultyStore {
    inner: InMemoryStore,
    countdown: Countdown,
    reads: Arc<Reads>,
}

/// One transaction of a [`FaultyStore`]. Every step asks the shared countdown
/// whether it is the one that fails.
struct FaultyTx<'a> {
    inner: Box<dyn LedgerTx + 'a>,
    countdown: Countdown,
}

impl FaultyTx<'_> {
    /// `Err` when this step is the one that must fail.
    fn step(&self) -> Result<(), StoreError> {
        let left = self.countdown.load(Ordering::SeqCst);
        if left == usize::MAX {
            return Ok(());
        }
        if left == 0 {
            return Err(StoreError::Internal("injected fault".to_string()));
        }
        self.countdown.store(left - 1, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl LedgerTx for FaultyTx<'_> {
    async fn transfer_receipt(&mut self, id: &TransferId) -> Result<Option<Receipt>, StoreError> {
        self.step()?;
        self.inner.transfer_receipt(id).await
    }

    async fn lock_accounts(
        &mut self,
        ids: &[AccountId],
    ) -> Result<Vec<Option<Account>>, StoreError> {
        self.step()?;
        self.inner.lock_accounts(ids).await
    }

    async fn spend_live(&mut self, ids: &[PostingId]) -> Result<Vec<PostingId>, StoreError> {
        self.step()?;
        self.inner.spend_live(ids).await
    }

    async fn create_postings(&mut self, postings: &[Posting]) -> Result<(), StoreError> {
        self.step()?;
        self.inner.create_postings(postings).await
    }

    async fn record_transfer(
        &mut self,
        record: &TransferRecord,
        involved: &[AccountId],
    ) -> Result<(), StoreError> {
        self.step()?;
        self.inner.record_transfer(record, involved).await
    }

    async fn append_account_version(&mut self, next: &Account) -> Result<(), StoreError> {
        self.step()?;
        self.inner.append_account_version(next).await
    }

    async fn append_event(&mut self, event: &LedgerEvent) -> Result<(), StoreError> {
        self.step()?;
        self.inner.append_event(event).await
    }

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.step()?;
        self.inner.commit().await
    }
}

#[async_trait]
impl CommitStore for FaultyStore {
    async fn begin(&self) -> Result<Box<dyn LedgerTx + '_>, StoreError> {
        Ok(Box::new(FaultyTx {
            inner: self.inner.begin().await?,
            countdown: self.countdown.clone(),
        }))
    }
}

#[async_trait]
impl AccountStore for FaultyStore {
    async fn get_accounts(&self, ids: &[AccountId]) -> Result<Vec<Account>, StoreError> {
        Reads::bump(&self.reads.accounts);
        self.inner.get_accounts(ids).await
    }
    async fn create_account(&self, account: Account) -> Result<u64, StoreError> {
        self.inner.create_account(account).await
    }
    async fn get_account_history(&self, id: &AccountId) -> Result<Vec<Account>, StoreError> {
        self.inner.get_account_history(id).await
    }
    async fn list_accounts(&self) -> Result<Vec<Account>, StoreError> {
        self.inner.list_accounts().await
    }
}

#[async_trait]
impl PostingStore for FaultyStore {
    async fn get_postings(&self, ids: &[PostingId]) -> Result<Vec<Posting>, StoreError> {
        self.inner.get_postings(ids).await
    }
    async fn get_postings_by_account(
        &self,
        id: i64,
        sub: Option<i64>,
        scope: PostingScope<'_>,
        state: PostingFilter,
    ) -> Result<Vec<Posting>, StoreError> {
        Reads::bump(&self.reads.postings);
        self.inner
            .get_postings_by_account(id, sub, scope, state)
            .await
    }
    async fn get_posting_states(&self, ids: &[PostingId]) -> Result<Vec<PostingState>, StoreError> {
        self.inner.get_posting_states(ids).await
    }
    async fn page_live_postings(
        &self,
        after: Option<PostingId>,
        limit: u32,
    ) -> Result<Vec<Posting>, StoreError> {
        self.inner.page_live_postings(after, limit).await
    }
    async fn live_balances(
        &self,
        keys: &[(AccountId, AssetId)],
    ) -> Result<Vec<Amount>, StoreError> {
        self.inner.live_balances(keys).await
    }
    async fn live_posting_count(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<u64, StoreError> {
        self.inner.live_posting_count(account, asset).await
    }
    async fn query_postings(&self, query: &PostingQuery) -> Result<Page<Posting>, StoreError> {
        self.inner.query_postings(query).await
    }
}

#[async_trait]
impl TransferStore for FaultyStore {
    async fn get_transfer(&self, id: &TransferId) -> Result<Option<TransferRecord>, StoreError> {
        self.inner.get_transfer(id).await
    }
    async fn get_transfers_for_account(
        &self,
        id: i64,
        sub: Option<i64>,
    ) -> Result<Vec<TransferRecord>, StoreError> {
        self.inner.get_transfers_for_account(id, sub).await
    }
    async fn query_transfers(
        &self,
        query: &TransferQuery,
    ) -> Result<Page<TransferRecord>, StoreError> {
        self.inner.query_transfers(query).await
    }
}

#[async_trait]
impl EventStore for FaultyStore {
    async fn append_event(&self, event: &LedgerEvent) -> Result<u64, StoreError> {
        self.inner.append_event(event).await
    }
    async fn get_events_since(
        &self,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<LedgerEvent>, StoreError> {
        self.inner.get_events_since(after_seq, limit).await
    }
}

#[async_trait]
impl AssetStore for FaultyStore {
    async fn create_asset(&self, asset: Asset) -> Result<u64, StoreError> {
        self.inner.create_asset(asset).await
    }
    async fn get_assets(&self, ids: &[AssetId]) -> Result<Vec<Asset>, StoreError> {
        Reads::bump(&self.reads.assets);
        self.inner.get_assets(ids).await
    }
    async fn get_asset_by_code(&self, code: &str) -> Result<Option<Asset>, StoreError> {
        self.inner.get_asset_by_code(code).await
    }
    async fn list_assets(&self) -> Result<Vec<Asset>, StoreError> {
        self.inner.list_assets().await
    }
}

#[async_trait]
impl BookStore for FaultyStore {
    async fn create_book(&self, book: Book) -> Result<u64, StoreError> {
        self.inner.create_book(book).await
    }
    async fn get_book(&self, id: &BookId) -> Result<Book, StoreError> {
        self.inner.get_book(id).await
    }
    async fn list_books(&self) -> Result<Vec<Book>, StoreError> {
        self.inner.list_books().await
    }
}

#[async_trait]
impl BalanceProjectionStore for FaultyStore {
    async fn append_balance_projection(
        &self,
        account: &AccountId,
        point: BalanceCachePoint,
    ) -> Result<(), StoreError> {
        self.inner.append_balance_projection(account, point).await
    }
    async fn get_closest_balance_projections(
        &self,
        keys: &[(AccountId, AssetId)],
        as_of: i64,
    ) -> Result<Vec<Option<BalanceProjection>>, StoreError> {
        Reads::bump(&self.reads.projections);
        self.inner
            .get_closest_balance_projections(keys, as_of)
            .await
    }
}

const EXTERNAL: i64 = 99;
const ALICE: i64 = 1;
const BOB: i64 = 2;

/// A ledger over a `FaultyStore`, with Alice funded and no fault armed. The
/// countdown comes back beside it, because arming a fault is a write to shared
/// state and `Ledger::new` takes the store by value.
async fn fixture() -> (Arc<Ledger>, Countdown, Arc<Asset>) {
    let (ledger, countdown, _, usd) = counting_fixture().await;
    (ledger, countdown, usd)
}

/// The same fixture, with the read counter the caller keeps a handle on.
async fn counting_fixture() -> (Arc<Ledger>, Countdown, Arc<Reads>, Arc<Asset>) {
    let countdown: Countdown = Arc::new(AtomicUsize::new(usize::MAX));
    let reads: Arc<Reads> = Arc::new(Reads::default());
    let ledger = Arc::new(Ledger::new(FaultyStore {
        inner: InMemoryStore::new(),
        countdown: countdown.clone(),
        reads: Arc::clone(&reads),
    }));
    let usd = ledger.asset("USD", "$", 2).await.unwrap();
    ledger.create_account(Account::new(EXTERNAL)).await.unwrap();
    for id in [ALICE, BOB] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await
            .unwrap();
    }
    ledger
        .transfer(EXTERNAL, ALICE, (1000i64, &usd), "float")
        .await
        .unwrap();
    (ledger, countdown, reads, usd)
}

fn payment(usd: &Arc<Asset>, amount: i64, reference: &str) -> Transfer {
    TransferBuilder::new()
        .transfer(ALICE, BOB, (amount, usd))
        .reference(reference)
        .build()
        .unwrap()
}

/// How many steps one commit transaction runs. Measured rather than assumed, so
/// the sweep below covers every step and no more.
async fn steps_in_a_commit() -> usize {
    let (ledger, countdown, usd) = fixture().await;
    for n in 0..64 {
        fail_after(&countdown, n);
        if ledger.commit(payment(&usd, 1, "probe")).await.is_ok() {
            return n;
        }
    }
    panic!("a commit took more than 64 transaction steps");
}

/// A fault at any step of a commit leaves the store exactly as it was. This is
/// the claim ADR-0012 makes, and the audit walk is what checks it.
#[tokio::test]
async fn a_fault_at_any_step_leaves_no_half_applied_state() {
    let steps = steps_in_a_commit().await;
    assert!(steps > 4, "a commit must run several steps, got {steps}");

    for step in 0..steps {
        let (ledger, countdown, usd) = fixture().await;
        let before = ledger.balance(ALICE, &usd.id).await.unwrap();
        let transfers_before = ledger
            .query_transfers(&TransferQuery::default())
            .await
            .unwrap()
            .items
            .len();

        fail_after(&countdown, step);
        let outcome = ledger.commit(payment(&usd, 250, "fault")).await;
        assert!(outcome.is_err(), "step {step} should have failed");

        never_fail(&countdown);
        let report = ledger.verify().await.unwrap();
        assert!(
            report.is_clean(),
            "step {step} left the store dirty: {:?}",
            report.findings
        );
        assert_eq!(
            ledger.balance(ALICE, &usd.id).await.unwrap(),
            before,
            "step {step} moved value"
        );
        assert_eq!(
            ledger
                .balance_exact(BOB, &usd.id)
                .await
                .unwrap()
                .minor_units(),
            0,
            "step {step} delivered value"
        );
        assert_eq!(
            ledger
                .query_transfers(&TransferQuery::default())
                .await
                .unwrap()
                .items
                .len(),
            transfers_before,
            "step {step} recorded a transfer"
        );
    }
}

/// A commit that follows a failed one applies normally. A rolled-back
/// transaction must leave no lock, no reserved id and no partial index row.
#[tokio::test]
async fn a_commit_after_a_fault_still_applies() {
    let (ledger, countdown, usd) = fixture().await;

    fail_after(&countdown, 3);
    assert!(ledger.commit(payment(&usd, 250, "fault")).await.is_err());

    never_fail(&countdown);
    ledger.commit(payment(&usd, 250, "after")).await.unwrap();

    assert_eq!(
        ledger
            .balance_exact(BOB, &usd.id)
            .await
            .unwrap()
            .minor_units(),
        250
    );
    assert!(ledger.verify().await.unwrap().is_clean());
}

/// A fault inside a batch applies none of its transfers, including the ones
/// whose own steps had already run. One transaction covers the whole batch
/// (ADR-0024), so the guarantee is the same one, over more work.
#[tokio::test]
async fn a_fault_inside_a_batch_applies_nothing() {
    let steps = steps_in_a_commit().await;

    // Far enough in that the first transfer of the batch has fully applied
    // inside the transaction before the fault lands.
    for step in [steps, steps + 2, steps * 2] {
        let (ledger, countdown, usd) = fixture().await;
        let batch = vec![
            payment(&usd, 100, "batch-a"),
            payment(&usd, 200, "batch-b"),
            payment(&usd, 300, "batch-c"),
        ];

        fail_after(&countdown, step);
        assert!(
            ledger.commit_all(&batch).await.is_err(),
            "step {step} should have failed"
        );

        never_fail(&countdown);
        let report = ledger.verify().await.unwrap();
        assert!(
            report.is_clean(),
            "step {step} left the store dirty: {:?}",
            report.findings
        );
        assert_eq!(
            ledger
                .balance_exact(BOB, &usd.id)
                .await
                .unwrap()
                .minor_units(),
            0,
            "step {step} delivered part of the batch"
        );
    }
}

/// The oracle must be able to fail. A walk that reports clean whatever happens
/// proves nothing about the sweep above, so this drives the store into a state
/// the walk is built to catch.
#[tokio::test]
async fn the_oracle_reports_a_store_that_is_dirty() {
    let (ledger, _countdown, usd) = fixture().await;
    ledger.commit(payment(&usd, 250, "real")).await.unwrap();
    assert!(ledger.verify().await.unwrap().is_clean());

    // Spend a live posting outside any commit, which is what a half-applied
    // transaction would have left behind.
    let live = ledger
        .store()
        .page_live_postings(None, 1)
        .await
        .unwrap()
        .first()
        .map(|p| p.id)
        .expect("the fixture holds a live posting");
    let mut tx = ledger.store().begin().await.unwrap();
    tx.spend_live(&[live]).await.unwrap();
    tx.commit().await.unwrap();

    let report = ledger.verify().await.unwrap();
    assert!(
        !report.is_clean(),
        "the walk missed a posting spent outside a commit"
    );
}

// ---------------------------------------------------------------------------
// How often a commit talks to the store
// ---------------------------------------------------------------------------

/// One commit reads the accounts it needs one time.
///
/// It used to read them three times: once per leg while resolving, again to pin
/// the snapshots, and again when validation loaded its state. A plain transfer
/// between two accounts therefore paid four reads. This is the assertion that
/// keeps it at one, because nothing else can: a round trip against a local file
/// costs so little that three of them vanish into the noise of a benchmark, and
/// the cost this change is about is a round trip against a database over a
/// network.
#[tokio::test]
async fn a_commit_reads_its_accounts_once() {
    let (ledger, _countdown, reads, usd) = counting_fixture().await;

    reads.reset();
    ledger.commit(payment(&usd, 10, "one-read")).await.unwrap();
    assert_eq!(
        reads.accounts(),
        1,
        "a commit must read its accounts in one call"
    );
}

/// A commit reads postings once for each account that owes a net, and for no
/// other account.
///
/// The read is narrowed to one side and to the legs that cover the net, so the
/// side an account settles on has to be decided one time. Counting the calls is
/// what pins that: an account that takes its leg rather than consuming one
/// reads nothing, and the account at the boundary of the ledger reads its own
/// side exactly once even though that side holds nothing for it.
#[tokio::test]
async fn a_commit_reads_postings_once_per_account_that_owes_a_net() {
    let (ledger, _countdown, reads, usd) = counting_fixture().await;

    reads.reset();
    ledger
        .commit(payment(&usd, 10, "one-posting-read"))
        .await
        .unwrap();
    assert_eq!(
        reads.postings(),
        1,
        "the payer settles a net from its own legs, and the payee takes a leg"
    );

    reads.reset();
    ledger
        .transfer(EXTERNAL, ALICE, (25i64, &usd), "boundary-read")
        .await
        .unwrap();
    assert_eq!(
        reads.postings(),
        1,
        "the boundary account reads the side it may consume, and nothing reads twice"
    );
}

/// A batch pays that once per transfer and not once per leg of each.
#[tokio::test]
async fn a_batch_reads_the_accounts_of_each_transfer_once() {
    let (ledger, _countdown, reads, usd) = counting_fixture().await;
    let transfers: Vec<Transfer> = (0..8)
        .map(|n| payment(&usd, 1, &format!("batch-{n}")))
        .collect();

    reads.reset();
    ledger.commit_all(&transfers).await.unwrap();
    assert_eq!(
        reads.accounts(),
        transfers.len(),
        "a batch must read the accounts of each transfer in one call"
    );
}

/// A pre-resolved envelope reads no accounts while resolving, because it does
/// not resolve. It must still read them only once: the snapshot backfill and
/// the load share that read rather than taking one each.
#[tokio::test]
async fn committing_a_pre_resolved_envelope_reads_its_accounts_once() {
    let (ledger, _countdown, reads, usd) = counting_fixture().await;
    let envelope = ledger
        .resolve(&payment(&usd, 10, "pre-resolved"))
        .await
        .unwrap();

    reads.reset();
    ledger.commit_envelope(envelope).await.unwrap();
    assert_eq!(
        reads.accounts(),
        1,
        "the snapshot backfill and the load must share one read"
    );
}
