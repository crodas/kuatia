//! In-memory store for tests and single-process embeddings.
//!
//! Accounts are stored as append-only version logs keyed by `AccountId`.

use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::RwLock;

use kuatia_types::autoid::AutoId;
use kuatia_types::internals;
use kuatia_types::internals::Cent;
use kuatia_types::{
    Account, AccountId, Amount, Asset, AssetId, Book, BookId, Posting, PostingFilter, PostingId,
    PostingState, TransferId,
};

use crate::error::StoreError;
use crate::events::{EventStore, LedgerEvent, event_dedup_key};
use crate::query::{filter_transfers, paginate};
use crate::store::{
    AccountStore, AssetStore, BalanceProjection, BalanceProjectionStore, BookStore, CommitOutcome,
    CommitRejection, CommitRequest, CommitStore, Page, PostingStore, TransferQuery, TransferRecord,
    TransferStore, TransitionOutcome, TransitionRejection,
};

/// Postings held as an immutable record table plus a live index. The live index
/// holds full row copies, so a live-set read never merges back to the immutable
/// record. Both sit under one lock, so the spend of a commit is atomic.
#[derive(Default)]
struct PostingTables {
    /// The append-only record of every posting; never mutated or removed.
    immutable: HashMap<PostingId, Posting>,
    /// Full copies of the unspent postings.
    live: HashMap<PostingId, Posting>,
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
    events: RwLock<Vec<LedgerEvent>>,
    assets: RwLock<HashMap<AssetId, Asset>>,
    books: RwLock<HashMap<BookId, Book>>,
    /// Append-only balance cache points keyed by `(account, asset)` (ADR-0019).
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
            events: RwLock::new(Vec::new()),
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
        balance: Amount,
        watermark: i64,
    ) -> Result<(), StoreError> {
        let id = self.autoid.next();
        let key = (*account, balance.asset_id());
        let mut projections = self.projections.write().await;
        projections.entry(key).or_default().push(BalanceProjection {
            id,
            account: *account,
            balance,
            watermark,
        });
        Ok(())
    }

    async fn get_closest_balance_projection(
        &self,
        account: &AccountId,
        asset: &AssetId,
        as_of: i64,
    ) -> Result<Option<BalanceProjection>, StoreError> {
        let projections = self.projections.read().await;
        Ok(projections.get(&(*account, *asset)).and_then(|points| {
            points
                .iter()
                .filter(|p| p.watermark <= as_of)
                .max_by_key(|p| (p.watermark, p.id))
                .cloned()
        }))
    }
}

// ---------------------------------------------------------------------------
// AccountStore
// ---------------------------------------------------------------------------

#[async_trait]
impl AccountStore for InMemoryStore {
    async fn get_account(&self, id: &AccountId) -> Result<Account, StoreError> {
        let accounts = self.accounts.read().await;
        accounts
            .get(id)
            .and_then(|v| v.last())
            .cloned()
            .ok_or_else(|| StoreError::NotFound(format!("account {id:?}")))
    }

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

    async fn get_postings_by_account(
        &self,
        id: i64,
        sub: Option<i64>,
        asset: Option<&AssetId>,
        filter: PostingFilter,
    ) -> Result<Vec<Posting>, StoreError> {
        let postings = self.postings.read().await;
        let matches = |p: &&Posting| {
            p.owner.id == id
                && sub.is_none_or(|s| p.owner.sub == s)
                && asset.is_none_or(|a| p.asset() == *a)
        };
        // Read the requested set directly, with no merge back to the immutable
        // record.
        let mut result: Vec<Posting> = match filter {
            PostingFilter::Live => postings.live.values().filter(matches).cloned().collect(),
            PostingFilter::All => postings
                .immutable
                .values()
                .filter(matches)
                .cloned()
                .collect(),
        };
        // Deterministic order by the posting id, matching the SQL backend and
        // `query_postings`; the maps above iterate in an unspecified order.
        result.sort_by_key(|p| p.id);
        Ok(result)
    }

    async fn live_posting_count(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<u64, StoreError> {
        let postings = self.postings.read().await;
        Ok(postings
            .live
            .values()
            .filter(|p| p.owner == *account && p.asset() == *asset)
            .count() as u64)
    }

    async fn live_balance(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Amount, StoreError> {
        let live = self
            .get_postings_by_account(
                account.id,
                Some(account.sub),
                Some(asset),
                PostingFilter::Live,
            )
            .await?;
        let sum = Cent::checked_sum(live.iter().map(|p| internals::cent(&p.amount)))
            .map_err(|_| StoreError::Internal("balance overflow".into()))?;
        // The asset comes from the registry rather than from a posting, so a
        // zero balance answers in the same asset as a non-zero one.
        let assets = self.assets.read().await;
        let row = assets
            .get(asset)
            .cloned()
            .ok_or_else(|| StoreError::NotFound(format!("asset {asset:?}")))?;
        Ok(internals::amount(Arc::new(row), sum))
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
fn append_event_locked(events: &mut Vec<LedgerEvent>, autoid: &AutoId, event: &LedgerEvent) {
    if let Some(key) = event_dedup_key(&event.kind)
        && events
            .iter()
            .any(|e| event_dedup_key(&e.kind).as_deref() == Some(key.as_str()))
    {
        return;
    }
    let seq = autoid.next() as u64;
    events.push(LedgerEvent {
        seq,
        timestamp: event.timestamp,
        kind: event.kind.clone(),
    });
}

#[async_trait]
impl CommitStore for InMemoryStore {
    async fn commit_envelope(&self, req: CommitRequest<'_>) -> Result<CommitOutcome, StoreError> {
        let overflow = || StoreError::Internal("commit: monetary overflow".to_string());

        // Fixed lock order: accounts → postings → transfers → transfer_accounts →
        // events. The whole apply happens under these guards, so the commit is
        // atomic and its guards cannot race a concurrent commit or transition.
        let accounts = self.accounts.read().await;
        let mut postings = self.postings.write().await;
        let mut transfers = self.transfers.write().await;
        let mut transfer_accounts = self.transfer_accounts.write().await;
        let mut events = self.events.write().await;

        let tid = req.transfer_id;

        // Idempotency: an already-committed transfer returns its receipt.
        if let Some(existing) = transfers.get(&tid) {
            return Ok(CommitOutcome::AlreadyCommitted(existing.receipt.clone()));
        }

        let account_of = |aid: &AccountId| -> Result<&Account, StoreError> {
            accounts
                .get(aid)
                .and_then(|v| v.last())
                .ok_or_else(|| StoreError::Internal(format!("commit: account {aid:?} missing")))
        };

        // Freeze/close guard, strict inside the lock.
        for aid in req.involved {
            let account = account_of(aid)?;
            if account.is_frozen() {
                return Ok(CommitOutcome::Rejected(CommitRejection::AccountFrozen(
                    *aid,
                )));
            }
            if account.is_closed() {
                return Ok(CommitOutcome::Rejected(CommitRejection::AccountClosed(
                    *aid,
                )));
            }
        }

        // Double-spend guard: every consumed id must still be Active. This is the
        // atomic single-winner claim; it applies nothing on a miss.
        for id in req.consume {
            if !postings.live.contains_key(id) {
                return Ok(CommitOutcome::Rejected(CommitRejection::DoubleSpend(*id)));
            }
        }

        // Balance floor and ceiling for accounts that carry one: the projected
        // live balance per touched (owner, asset) must stay inside it. Computed
        // from the surviving active rows (post-consume) plus created deltas, in
        // Rust with checked arithmetic, segregated by subaccount.
        let consumed_set: HashSet<PostingId> = req.consume.iter().copied().collect();
        for aid in req.involved {
            let account = account_of(aid)?;
            let (forbids_overdraft, forbids_surplus) =
                (account.forbids_overdraft(), account.forbids_surplus());
            if !forbids_overdraft && !forbids_surplus {
                continue;
            }
            let mut assets: HashSet<AssetId> = HashSet::new();
            for p in req.create.iter().filter(|p| p.owner == *aid) {
                assets.insert(p.asset());
            }
            for id in req.consume {
                if let Some(p) = postings.live.get(id).filter(|p| p.owner == *aid) {
                    assets.insert(p.asset());
                }
            }
            for asset in assets {
                let live_sum = Cent::checked_sum(
                    postings
                        .live
                        .values()
                        .filter(|p| {
                            p.owner == *aid && p.asset() == asset && !consumed_set.contains(&p.id)
                        })
                        .map(|p| internals::cent(&p.amount)),
                )
                .map_err(|_| overflow())?;
                let created_sum = Cent::checked_sum(
                    req.create
                        .iter()
                        .filter(|p| p.owner == *aid && p.asset() == asset)
                        .map(|p| internals::cent(&p.amount)),
                )
                .map_err(|_| overflow())?;
                let projected = live_sum.checked_add(created_sum).map_err(|_| overflow())?;
                if forbids_overdraft && projected.is_negative() {
                    return Ok(CommitOutcome::Rejected(
                        CommitRejection::OverdraftExceeded {
                            account: *aid,
                            asset,
                            projected,
                        },
                    ));
                }
                if forbids_surplus && projected.is_positive() {
                    return Ok(CommitOutcome::Rejected(CommitRejection::SurplusExceeded {
                        account: *aid,
                        asset,
                        projected,
                    }));
                }
            }
        }

        // Apply: spend consumed (immutable copy stays → Spent), insert+activate
        // created, store and index the transfer, append the event.
        for id in req.consume {
            postings.live.remove(id);
        }
        for p in req.create {
            postings.immutable.entry(p.id).or_insert_with(|| p.clone());
            postings.live.insert(p.id, p.clone());
        }
        transfer_accounts.insert(tid, req.involved.to_vec());
        let receipt = req.record.receipt.clone();
        transfers.insert(tid, req.record);
        append_event_locked(&mut events, &self.autoid, &req.event);

        Ok(CommitOutcome::Committed(receipt))
    }

    async fn commit_transition(
        &self,
        next: Account,
        event: LedgerEvent,
    ) -> Result<TransitionOutcome, StoreError> {
        // Lock order accounts → events, a prefix of the commit order, so the two
        // atomic writers never deadlock.
        let mut accounts = self.accounts.write().await;
        let mut events = self.events.write().await;

        let id = next.id;
        let versions = accounts
            .get_mut(&id)
            .ok_or_else(|| StoreError::Internal(format!("transition: account {id:?} missing")))?;
        let current = versions.last().ok_or_else(|| {
            StoreError::Internal(format!("transition: account {id:?} has no version"))
        })?;

        if current.is_closed() {
            return Ok(TransitionOutcome::Rejected(
                TransitionRejection::AlreadyClosed(id),
            ));
        }
        let current_version = current.version;
        if current_version >= next.version {
            // Already applied: ensure the (idempotent) event and report it.
            append_event_locked(&mut events, &self.autoid, &event);
            return Ok(TransitionOutcome::AlreadyApplied);
        }
        let expected = current_version
            .checked_add(1)
            .ok_or_else(|| StoreError::Internal("account version overflow".to_string()))?;
        if next.version != expected {
            return Ok(TransitionOutcome::Rejected(
                TransitionRejection::VersionConflict {
                    account: id,
                    expected: next.version,
                },
            ));
        }
        versions.push(next);
        append_event_locked(&mut events, &self.autoid, &event);
        Ok(TransitionOutcome::Applied)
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
        if let Some(key) = event_dedup_key(&event.kind)
            && let Some(existing) = events
                .iter()
                .find(|e| event_dedup_key(&e.kind).as_deref() == Some(key.as_str()))
        {
            return Ok(existing.seq);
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

    async fn get_asset(&self, id: &AssetId) -> Result<Asset, StoreError> {
        let assets = self.assets.read().await;
        assets
            .get(id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound(format!("asset {id:?}")))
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
