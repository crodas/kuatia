//! In-memory store for tests and single-process embeddings.
//!
//! Accounts are stored as append-only version logs keyed by `AccountId`.

use async_trait::async_trait;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockWriteGuard};

use kuatia_types::autoid::AutoId;
use kuatia_types::internals;
use kuatia_types::internals::Cent;
use kuatia_types::{
    Account, AccountId, Amount, Asset, AssetId, Book, BookId, Posting, PostingFilter, PostingId,
    PostingState, Receipt, TransferId,
};

use crate::error::StoreError;
use crate::events::{EventStore, LedgerEvent, LedgerEventKind, event_dedup_key};
use crate::query::{cover_order, filter_transfers, paginate};
use crate::store::{
    AccountStore, AssetStore, BalanceCachePoint, BalanceProjection, BalanceProjectionStore,
    BookStore, CommitStore, Page, PostingScope, PostingStore, TransferQuery, TransferRecord,
    TransferStore,
};
use crate::tx::LedgerTx;

/// Postings held as an immutable record table plus a live index. The live index
/// holds full row copies, so a live-set read never merges back to the immutable
/// record. Both sit under one lock, so the spend of a commit is atomic.
#[derive(Default)]
struct PostingTables {
    /// The append-only record of every posting; never mutated or removed.
    immutable: HashMap<PostingId, Posting>,
    /// Full copies of the unspent postings.
    live: HashMap<PostingId, Posting>,
    /// Live posting ids per owning account, and per base account id. Without
    /// them a per-account read filters the whole live map, so a commit against
    /// one account pays for every live posting in the store. The SQL backend
    /// has the same two access paths as indexes.
    live_by_owner: HashMap<AccountId, HashSet<PostingId>>,
    live_by_base: HashMap<i64, HashSet<PostingId>>,
}

impl PostingTables {
    /// Add a posting to the live index and to both of its indexes. Every write
    /// goes through here, so an index cannot fall behind the map.
    fn insert_live(&mut self, posting: Posting) {
        self.live_by_owner
            .entry(posting.owner)
            .or_default()
            .insert(posting.id);
        self.live_by_base
            .entry(posting.owner.id)
            .or_default()
            .insert(posting.id);
        self.live.insert(posting.id, posting);
    }

    /// Take a posting out of the live index, with its index rows.
    fn remove_live(&mut self, id: &PostingId) -> Option<Posting> {
        let posting = self.live.remove(id)?;
        if let Some(ids) = self.live_by_owner.get_mut(&posting.owner) {
            ids.remove(id);
            if ids.is_empty() {
                self.live_by_owner.remove(&posting.owner);
            }
        }
        if let Some(ids) = self.live_by_base.get_mut(&posting.owner.id) {
            ids.remove(id);
            if ids.is_empty() {
                self.live_by_base.remove(&posting.owner.id);
            }
        }
        Some(posting)
    }

    /// The live postings of one base account, narrowed by subaccount and by
    /// asset. `None` for either widens the read to every value of it.
    fn live_of(&self, id: i64, sub: Option<i64>, asset: Option<&AssetId>) -> Vec<&Posting> {
        let ids = match sub {
            Some(sub) => self.live_by_owner.get(&AccountId { id, sub }),
            None => self.live_by_base.get(&id),
        };
        ids.into_iter()
            .flatten()
            .filter_map(|pid| self.live.get(pid))
            .filter(|p| asset.is_none_or(|a| p.asset() == *a))
            .collect()
    }
}

/// The event stream plus a dedup index. An append is idempotent on the dedup
/// key, and finding that key by a scan formats a key per stored event, so an
/// append was linear in the whole ledger. The commit benchmark measured it.
#[derive(Default)]
struct EventLog {
    entries: Vec<LedgerEvent>,
    /// Dedup key to the position of the event that holds it. The position is
    /// what lets a rolled-back transaction drop the keys it added.
    keys: HashMap<String, usize>,
}

impl EventLog {
    /// The `seq` of the event already stored under the dedup key of `kind`.
    fn seq_of(&self, kind: &LedgerEventKind) -> Option<u64> {
        let key = event_dedup_key(kind)?;
        let at = *self.keys.get(&key)?;
        self.entries.get(at).map(|e| e.seq)
    }

    /// Append an event that no dedup key already claims.
    fn push(&mut self, event: LedgerEvent) {
        if let Some(key) = event_dedup_key(&event.kind) {
            self.keys.insert(key, self.entries.len());
        }
        self.entries.push(event);
    }

    /// Drop every event after `len`, with the keys they claimed. A rollback
    /// takes this, so a key cannot outlive the event that carried it.
    fn truncate(&mut self, len: usize) {
        if self.entries.len() <= len {
            return;
        }
        for event in &self.entries[len..] {
            if let Some(key) = event_dedup_key(&event.kind) {
                self.keys.remove(&key);
            }
        }
        self.entries.truncate(len);
    }
}

/// In-memory [`Store`](crate::store::Store) implementation backed by
/// `RwLock<HashMap>`.
pub struct InMemoryStore {
    postings: RwLock<PostingTables>,
    accounts: RwLock<HashMap<AccountId, Vec<Account>>>,
    transfers: RwLock<HashMap<TransferId, TransferRecord>>,
    /// Transfer-participation index: the `involved` set the caller passed to
    /// the commit. It mirrors the SQL `transfer_accounts` table, so both
    /// backends resolve `get_transfers_for_account` from the same instruction.
    transfer_accounts: RwLock<HashMap<TransferId, Vec<AccountId>>>,
    events: RwLock<EventLog>,
    assets: RwLock<HashMap<AssetId, Asset>>,
    books: RwLock<HashMap<BookId, Book>>,
    /// Append-only balance cache points keyed by `(account, asset)` (ADR-0011).
    projections: RwLock<HashMap<(AccountId, AssetId), Vec<BalanceProjection>>>,
    autoid: AutoId,
}

impl Default for InMemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryStore {
    /// Create an empty in-memory store.
    pub fn new() -> Self {
        Self {
            postings: RwLock::new(PostingTables::default()),
            accounts: RwLock::new(HashMap::new()),
            transfers: RwLock::new(HashMap::new()),
            transfer_accounts: RwLock::new(HashMap::new()),
            events: RwLock::new(EventLog::default()),
            assets: RwLock::new(HashMap::new()),
            books: RwLock::new(HashMap::new()),
            projections: RwLock::new(HashMap::new()),
            autoid: AutoId::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// BalanceProjectionStore
// ---------------------------------------------------------------------------

#[async_trait]
impl BalanceProjectionStore for InMemoryStore {
    async fn append_balance_projection(
        &self,
        account: &AccountId,
        point: BalanceCachePoint,
    ) -> Result<(), StoreError> {
        let id = self.autoid.next();
        let key = (*account, point.balance.asset_id());
        let mut projections = self.projections.write().await;
        projections.entry(key).or_default().push(BalanceProjection {
            id,
            account: *account,
            point,
        });
        Ok(())
    }

    async fn get_closest_balance_projections(
        &self,
        keys: &[(AccountId, AssetId)],
        as_of: i64,
    ) -> Result<Vec<Option<BalanceProjection>>, StoreError> {
        // One read guard for the whole set. A loop over an in-memory map is not
        // a round trip, so the set form here buys the lock and not the lookup.
        let projections = self.projections.read().await;
        Ok(keys
            .iter()
            .map(|key| {
                projections.get(key).and_then(|points| {
                    points
                        .iter()
                        .filter(|p| p.point.watermark <= as_of)
                        .max_by_key(|p| (p.point.watermark, p.id))
                        .cloned()
                })
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// AccountStore
// ---------------------------------------------------------------------------

#[async_trait]
impl AccountStore for InMemoryStore {
    async fn get_accounts(&self, ids: &[AccountId]) -> Result<Vec<Account>, StoreError> {
        let accounts = self.accounts.read().await;
        let mut result = Vec::with_capacity(ids.len());
        for id in ids {
            let account = accounts
                .get(id)
                .and_then(|v| v.last())
                .cloned()
                .ok_or_else(|| StoreError::NotFound(format!("account {id:?}")))?;
            result.push(account);
        }
        Ok(result)
    }

    async fn create_account(&self, account: Account) -> Result<u64, StoreError> {
        let id = account.id;
        let mut accounts = self.accounts.write().await;
        if accounts.contains_key(&id) {
            return Ok(0);
        }
        accounts.insert(id, vec![account]);
        Ok(1)
    }

    async fn get_account_history(&self, id: &AccountId) -> Result<Vec<Account>, StoreError> {
        let accounts = self.accounts.read().await;
        accounts
            .get(id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound(format!("account {id:?}")))
    }

    async fn list_accounts(&self) -> Result<Vec<Account>, StoreError> {
        let accounts = self.accounts.read().await;
        Ok(accounts
            .values()
            .filter_map(|v| v.last().cloned())
            .collect())
    }
}

// ---------------------------------------------------------------------------
// PostingStore
// ---------------------------------------------------------------------------

#[async_trait]
impl PostingStore for InMemoryStore {
    async fn get_postings(&self, ids: &[PostingId]) -> Result<Vec<Posting>, StoreError> {
        let postings = self.postings.read().await;
        let mut result = Vec::with_capacity(ids.len());
        for id in ids {
            let posting = postings
                .immutable
                .get(id)
                .ok_or_else(|| StoreError::NotFound(format!("posting {id:?}")))?;
            result.push(posting.clone());
        }
        Ok(result)
    }

    async fn page_live_postings(
        &self,
        after: Option<PostingId>,
        limit: u32,
    ) -> Result<Vec<Posting>, StoreError> {
        let postings = self.postings.read().await;
        let mut live: Vec<Posting> = postings
            .live
            .values()
            .filter(|p| after.is_none_or(|a| p.id > a))
            .cloned()
            .collect();
        live.sort_by_key(|p| p.id);
        live.truncate(limit as usize);
        Ok(live)
    }

    async fn get_postings_by_account(
        &self,
        id: i64,
        sub: Option<i64>,
        scope: PostingScope<'_>,
        state: PostingFilter,
    ) -> Result<Vec<Posting>, StoreError> {
        let asset = scope.asset();
        let cover = scope.cover();
        let postings = self.postings.read().await;
        // Read the requested set directly, with no merge back to the immutable
        // record. The live side goes through the index; the immutable record has
        // none, because nothing on a request path reads the whole history.
        //
        // Borrowed first and cloned after. A cover cuts the set down, so
        // cloning before the cut would copy legs the answer never carries.
        let found: Vec<&Posting> = match state {
            PostingFilter::Live => postings
                .live_of(id, sub, asset.as_ref())
                .into_iter()
                .filter(|p| cover.is_none_or(|net| p.direction() == net.direction()))
                .collect(),
            PostingFilter::All => postings
                .immutable
                .values()
                .filter(|p: &&Posting| {
                    p.owner.id == id
                        && sub.is_none_or(|s| p.owner.sub == s)
                        && asset.is_none_or(|a| p.asset() == a)
                        && cover.is_none_or(|net| p.direction() == net.direction())
                })
                .collect(),
        };
        let Some(cover) = cover else {
            // Deterministic order by the posting id, matching the SQL backend
            // and `query_postings`; the maps above iterate in an unspecified
            // order.
            let mut result: Vec<Posting> = found.into_iter().cloned().collect();
            result.sort_by_key(|p| p.id);
            return Ok(result);
        };
        Ok(cover_order(&found, cover)?
            .into_iter()
            .map(|at| found[at].clone())
            .collect())
    }

    async fn live_posting_count(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<u64, StoreError> {
        let postings = self.postings.read().await;
        Ok(postings
            .live_of(account.id, Some(account.sub), Some(asset))
            .len() as u64)
    }

    async fn live_balances(
        &self,
        keys: &[(AccountId, AssetId)],
    ) -> Result<Vec<Amount>, StoreError> {
        // One guard over the postings and one over the registry, for the whole
        // set. A loop over an in-memory index is not a round trip, so what the
        // set form buys here is taking each lock once instead of per key.
        let postings = self.postings.read().await;
        let assets = self.assets.read().await;
        let mut out = Vec::with_capacity(keys.len());
        for (account, asset) in keys {
            let live = postings.live_of(account.id, Some(account.sub), Some(asset));
            let sum = Cent::checked_sum(live.iter().map(|p| internals::signed(&p.amount)))
                .map_err(|_| StoreError::Internal("balance overflow".into()))?;
            // The asset comes from the registry rather than from a posting, so
            // a zero balance answers in the same asset as a non-zero one.
            let row = assets
                .get(asset)
                .cloned()
                .ok_or_else(|| StoreError::NotFound(format!("asset {asset:?}")))?;
            out.push(internals::from_signed(Arc::new(row), sum));
        }
        Ok(out)
    }

    async fn get_posting_states(&self, ids: &[PostingId]) -> Result<Vec<PostingState>, StoreError> {
        let postings = self.postings.read().await;
        Ok(ids
            .iter()
            .map(|id| {
                if postings.live.contains_key(id) {
                    PostingState::Live
                } else if postings.immutable.contains_key(id) {
                    PostingState::Spent
                } else {
                    PostingState::Missing
                }
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// TransferStore
// ---------------------------------------------------------------------------

#[async_trait]
impl TransferStore for InMemoryStore {
    async fn get_transfer(&self, id: &TransferId) -> Result<Option<TransferRecord>, StoreError> {
        let transfers = self.transfers.read().await;
        Ok(transfers.get(id).cloned())
    }

    async fn get_transfers_for_account(
        &self,
        id: i64,
        sub: Option<i64>,
    ) -> Result<Vec<TransferRecord>, StoreError> {
        // Resolve participation from the `involved` index, not from postings, so
        // this backend answers exactly what the commit was told, matching the SQL
        // `transfer_accounts` join. Lock order transfers then index.
        let transfers = self.transfers.read().await;
        let transfer_accounts = self.transfer_accounts.read().await;
        let matches = |owner: &AccountId| owner.id == id && sub.is_none_or(|s| owner.sub == s);
        let mut result: Vec<TransferRecord> = transfer_accounts
            .iter()
            .filter(|(_, accounts)| accounts.iter().any(matches))
            .filter_map(|(tid, _)| transfers.get(tid).cloned())
            .collect();
        result.sort_by_key(|r| r.created_at);
        Ok(result)
    }

    async fn query_transfers(
        &self,
        query: &TransferQuery,
    ) -> Result<Page<TransferRecord>, StoreError> {
        // Load candidates: narrow by the participation index when an account is
        // given, otherwise scan every stored transfer (the same store-wide
        // answer the SQL backend gives for `account == None`). Then apply the
        // shared time-window/book filter and page cut.
        let candidates = match query.account {
            Some(account) => self.get_transfers_for_account(account, query.sub).await?,
            None => {
                let transfers = self.transfers.read().await;
                let mut all: Vec<TransferRecord> = transfers.values().cloned().collect();
                all.sort_by_key(|r| r.created_at);
                all
            }
        };
        Ok(paginate(
            filter_transfers(candidates, query),
            query.offset,
            query.limit,
        ))
    }
}

// ---------------------------------------------------------------------------
// CommitStore
// ---------------------------------------------------------------------------

/// Append `event` into an event log that is already locked, with the dedup on
/// its key. Mirrors [`EventStore::append_event`], but takes the guard the
/// atomic commit already holds, so the whole commit stays under one set of
/// locks.
fn append_event_locked(events: &mut EventLog, autoid: &AutoId, event: &LedgerEvent) {
    if events.seq_of(&event.kind).is_some() {
        return;
    }
    let seq = autoid.next() as u64;
    events.push(LedgerEvent {
        seq,
        timestamp: event.timestamp,
        kind: event.kind.clone(),
    });
}

/// What a transaction has changed, so a drop can put it back.
///
/// These tables have no rollback of their own, and a commit is all-or-nothing.
/// A log of what one transaction touched stays proportional to that
/// transaction, which a copy of the tables would not.
#[derive(Default)]
struct Undo {
    live_removed: Vec<Posting>,
    live_inserted: Vec<PostingId>,
    immutable_inserted: Vec<PostingId>,
    transfers_inserted: Vec<TransferId>,
    versions_appended: Vec<AccountId>,
    events_len: usize,
}

/// One transaction over [`InMemoryStore`], as the write guards it holds.
///
/// One guard per map, held for the life of the handle, is what makes the
/// transaction atomic here. No other writer runs while it is open, and no
/// reader sees a half-applied state. The guards are taken in the order the
/// store fixes, `accounts → postings → transfers → transfer_accounts →
/// events`, so two transactions cannot deadlock against each other.
struct MemTx<'a> {
    accounts: RwLockWriteGuard<'a, HashMap<AccountId, Vec<Account>>>,
    postings: RwLockWriteGuard<'a, PostingTables>,
    transfers: RwLockWriteGuard<'a, HashMap<TransferId, TransferRecord>>,
    transfer_accounts: RwLockWriteGuard<'a, HashMap<TransferId, Vec<AccountId>>>,
    events: RwLockWriteGuard<'a, EventLog>,
    autoid: &'a AutoId,
    undo: Undo,
    committed: bool,
}

impl Drop for MemTx<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for id in self.undo.live_inserted.drain(..) {
            self.postings.remove_live(&id);
        }
        for id in self.undo.immutable_inserted.drain(..) {
            self.postings.immutable.remove(&id);
        }
        for posting in self.undo.live_removed.drain(..) {
            self.postings.insert_live(posting);
        }
        for tid in self.undo.transfers_inserted.drain(..) {
            self.transfers.remove(&tid);
            self.transfer_accounts.remove(&tid);
        }
        for id in self.undo.versions_appended.drain(..) {
            if let Some(versions) = self.accounts.get_mut(&id) {
                versions.pop();
            }
        }
        self.events.truncate(self.undo.events_len);
    }
}

#[async_trait]
impl LedgerTx for MemTx<'_> {
    async fn transfer_receipt(&mut self, id: &TransferId) -> Result<Option<Receipt>, StoreError> {
        Ok(self.transfers.get(id).map(|record| record.receipt.clone()))
    }

    async fn lock_accounts(
        &mut self,
        ids: &[AccountId],
    ) -> Result<Vec<Option<Account>>, StoreError> {
        // The write guard this handle already holds is the lock, for every id
        // at once, so nothing here has to order them.
        Ok(ids
            .iter()
            .map(|id| self.accounts.get(id).and_then(|v| v.last()).cloned())
            .collect())
    }

    async fn spend_live(&mut self, ids: &[PostingId]) -> Result<Vec<PostingId>, StoreError> {
        let mut spent = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(posting) = self.postings.remove_live(id) {
                spent.push(posting.id);
                self.undo.live_removed.push(posting);
            }
        }
        Ok(spent)
    }

    async fn create_postings(&mut self, postings: &[Posting]) -> Result<(), StoreError> {
        for p in postings {
            if let Entry::Vacant(slot) = self.postings.immutable.entry(p.id) {
                slot.insert(p.clone());
                self.undo.immutable_inserted.push(p.id);
            }
            self.postings.insert_live(p.clone());
            self.undo.live_inserted.push(p.id);
        }
        Ok(())
    }

    async fn record_transfer(
        &mut self,
        record: &TransferRecord,
        involved: &[AccountId],
    ) -> Result<(), StoreError> {
        let tid = record.receipt.transfer_id;
        self.transfers.insert(tid, record.clone());
        self.transfer_accounts.insert(tid, involved.to_vec());
        self.undo.transfers_inserted.push(tid);
        Ok(())
    }

    async fn append_account_version(&mut self, next: &Account) -> Result<(), StoreError> {
        let versions = self.accounts.get_mut(&next.id).ok_or_else(|| {
            StoreError::Internal(format!("transition: account {:?} missing", next.id))
        })?;
        versions.push(next.clone());
        self.undo.versions_appended.push(next.id);
        Ok(())
    }

    async fn append_event(&mut self, event: &LedgerEvent) -> Result<(), StoreError> {
        append_event_locked(&mut self.events, self.autoid, event);
        Ok(())
    }

    async fn commit(mut self: Box<Self>) -> Result<(), StoreError> {
        // The writes already landed under the guards, so a commit is the
        // decision not to put them back.
        self.committed = true;
        Ok(())
    }
}

#[async_trait]
impl CommitStore for InMemoryStore {
    async fn begin(&self) -> Result<Box<dyn LedgerTx + '_>, StoreError> {
        // Fixed guard order: accounts → postings → transfers → transfer_accounts
        // → events. `commit_transition` once took a prefix of it and the commit
        // took a read guard on accounts; one handle serves both now, so it takes
        // the write guard throughout.
        let accounts = self.accounts.write().await;
        let postings = self.postings.write().await;
        let transfers = self.transfers.write().await;
        let transfer_accounts = self.transfer_accounts.write().await;
        let events = self.events.write().await;
        let events_len = events.entries.len();

        Ok(Box::new(MemTx {
            accounts,
            postings,
            transfers,
            transfer_accounts,
            events,
            autoid: &self.autoid,
            undo: Undo {
                events_len,
                ..Undo::default()
            },
            committed: false,
        }))
    }
}

// ---------------------------------------------------------------------------
// EventStore
// ---------------------------------------------------------------------------

#[async_trait]
impl EventStore for InMemoryStore {
    async fn append_event(&self, event: &LedgerEvent) -> Result<u64, StoreError> {
        let mut events = self.events.write().await;
        // Idempotent on the dedup key: a replayed transfer or lifecycle-transition
        // event returns the existing seq instead of inserting a duplicate.
        if let Some(seq) = events.seq_of(&event.kind) {
            return Ok(seq);
        }
        let seq = self.autoid.next() as u64;
        events.push(LedgerEvent {
            seq,
            timestamp: event.timestamp,
            kind: event.kind.clone(),
        });
        Ok(seq)
    }

    async fn get_events_since(
        &self,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<LedgerEvent>, StoreError> {
        let events = self.events.read().await;
        Ok(events
            .entries
            .iter()
            .filter(|e| e.seq > after_seq)
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

#[async_trait]
impl AssetStore for InMemoryStore {
    async fn create_asset(&self, asset: Asset) -> Result<u64, StoreError> {
        let mut assets = self.assets.write().await;
        if assets.contains_key(&asset.id) {
            return Ok(0);
        }
        assets.insert(asset.id, asset);
        Ok(1)
    }

    async fn get_assets(&self, ids: &[AssetId]) -> Result<Vec<Asset>, StoreError> {
        let assets = self.assets.read().await;
        ids.iter()
            .map(|id| {
                assets
                    .get(id)
                    .cloned()
                    .ok_or_else(|| StoreError::NotFound(format!("asset {id:?}")))
            })
            .collect()
    }

    async fn get_asset_by_code(&self, code: &str) -> Result<Option<Asset>, StoreError> {
        let assets = self.assets.read().await;
        Ok(assets.values().find(|a| a.code == code).cloned())
    }

    async fn list_assets(&self) -> Result<Vec<Asset>, StoreError> {
        let assets = self.assets.read().await;
        Ok(assets.values().cloned().collect())
    }
}

#[async_trait]
impl BookStore for InMemoryStore {
    async fn create_book(&self, book: Book) -> Result<u64, StoreError> {
        let mut books = self.books.write().await;
        if books.contains_key(&book.id) {
            return Ok(0);
        }
        books.insert(book.id, book);
        Ok(1)
    }

    async fn get_book(&self, id: &BookId) -> Result<Book, StoreError> {
        let books = self.books.read().await;
        books
            .get(id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound(format!("book {id:?}")))
    }

    async fn list_books(&self) -> Result<Vec<Book>, StoreError> {
        let books = self.books.read().await;
        Ok(books.values().cloned().collect())
    }
}
