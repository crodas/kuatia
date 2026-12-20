//! The storage abstraction, which holds the pure decision logic apart from IO.
//!
//! The [`Store`] trait composes focused sub-traits. Every posting and
//! account-version write goes through [`CommitStore`]. It applies a whole
//! transfer or a whole transition in one transaction (ADR-0012), so no caller
//! can leave half of one applied.
//! - [`AccountStore`]: account creation and version reads
//! - [`PostingStore`]: posting reads and the live balance
//! - [`TransferStore`]: committed transfer reads
//! - [`CommitStore`]: the atomic commit boundary (ADR-0012)
//! - [`EventStore`]: the ledger event log
//! - [`AssetStore`]: the asset registry
//! - [`BookStore`]: book persistence
//! - [`BalanceProjectionStore`]: the cached balance projection (ADR-0011)

use async_trait::async_trait;
use kuatia_types::{
    Account, AccountId, Amount, Asset, AssetId, Book, BookId, Envelope, Posting, PostingFilter,
    PostingId, PostingState, Receipt, TransferId, ValueDate,
};

use crate::error::StoreError;
use crate::events::{EventStore, LedgerEvent};
use crate::tx::{LedgerTx, apply_batch, apply_envelope, apply_transition};

/// Pairs a committed transfer with its receipt.
#[derive(Debug, Clone)]
pub struct TransferRecord {
    /// The envelope that was committed.
    pub envelope: Envelope,
    /// The receipt that proves the commit.
    pub receipt: Receipt,
    /// Unix milliseconds when this record was created.
    pub created_at: i64,
    /// The `CANONICAL_VERSION` that wrote this row, which is part of the hash
    /// preimage. `None` is a row written before the column existed, whose
    /// version cannot be recovered, so a recompute of its id proves nothing
    /// (ADR-0031).
    pub canonical_version: Option<u8>,
}

/// The page window and the filters a posting query takes.
#[derive(Debug, Clone)]
pub struct PostingQuery {
    /// Keep only the postings this base account owns.
    pub account: i64,
    /// Restrict to one subaccount; `None` spans every subaccount of `account`.
    pub sub: Option<i64>,
    /// Keep only one asset.
    pub asset: Option<AssetId>,
    /// Keep only one derived lifecycle state.
    pub filter: PostingFilter,
    /// Max results to return.
    pub limit: Option<u32>,
    /// Number of results to skip.
    pub offset: Option<u32>,
}

/// What a posting read is narrowed to past the account.
///
/// A cover names its asset in its own net, so an asset beside a cover states it
/// a second time and the two can disagree. Then a magnitude sum crosses two
/// assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostingScope<'a> {
    /// Every asset the account holds.
    All,
    /// One asset.
    Asset(&'a AssetId),
    /// What posting selection will do with the set, so the read can stop early.
    ///
    /// Selection consumes the legs of one side and takes the largest first, so
    /// a read that answers the whole live set hands it rows it is certain to
    /// discard. The net says both halves of that: its direction is the side
    /// selection may consume, and its magnitude is what it owes.
    /// [`PostingStore::get_postings_by_account`] states what a backend must
    /// answer for it.
    ///
    /// The caller owes the orientation. A net pointing the other way narrows
    /// the read to a side selection never looks at, which leaves it to mint or
    /// to refuse against legs the account holds, and no backend can tell the
    /// two apart. `side_to_consume` in `kuatia-core` is the one function that
    /// decides the side, and a caller reads it rather than its own guess.
    ///
    /// A zero net is always a credit, because a magnitude of nothing points
    /// nowhere. Nothing observes that: such a read answers no leg on either
    /// side, and a movement of zero is refused before it reaches here.
    Cover(&'a Amount),
}

impl<'a> PostingScope<'a> {
    /// The asset to cut the set to, which a cover carries in its net.
    pub fn asset(&self) -> Option<AssetId> {
        match self {
            Self::All => None,
            Self::Asset(asset) => Some(**asset),
            Self::Cover(net) => Some(net.asset_id()),
        }
    }

    /// The net to cover, when this scope is one.
    pub fn cover(&self) -> Option<&'a Amount> {
        match self {
            Self::All | Self::Asset(_) => None,
            Self::Cover(net) => Some(net),
        }
    }
}

/// The page window and the filters a transfer query takes.
#[derive(Debug, Clone, Default)]
pub struct TransferQuery {
    /// Keep only the transfers this base account takes part in.
    pub account: Option<i64>,
    /// Restrict to one subaccount; `None` spans every subaccount of `account`.
    pub sub: Option<i64>,
    /// Inclusive lower bound on commit time (unix millis).
    pub from_ts: Option<i64>,
    /// Exclusive upper bound on commit time (unix millis).
    pub to_ts: Option<i64>,
    /// Inclusive lower bound on the value date. Separate from `from_ts`,
    /// because an entry can be booked in one period and valued in another. A
    /// report asks for one or the other, and never both at once.
    pub from_value_date: Option<ValueDate>,
    /// Exclusive upper bound on the value date.
    pub to_value_date: Option<ValueDate>,
    /// Keep only one book.
    pub book: Option<BookId>,
    /// Max results to return.
    pub limit: Option<u32>,
    /// Number of results to skip.
    pub offset: Option<u32>,
}

/// A page of results with total count for pagination.
///
/// The pagination contract every backend implements. `items` is the page cut by
/// the `(offset, limit)` window of the query. `total` is the count of every row
/// that matches, and it takes no account of that window. An in-memory backend
/// satisfies it through [`paginate`](crate::query::paginate), and a SQL backend
/// through `LIMIT`/`OFFSET` plus a separate `COUNT(*)`.
#[derive(Debug, Clone)]
pub struct Page<T> {
    /// The items in this page (the `(offset, limit)` window).
    pub items: Vec<T>,
    /// Count of every row that matches, before the page window applies.
    pub total: u64,
}

// ---------------------------------------------------------------------------
// Sub-traits
// ---------------------------------------------------------------------------

/// Account creation and version reads; a version is only ever appended by
/// [`CommitStore::commit_transition`].
#[async_trait]
pub trait AccountStore: Send + Sync {
    /// Fetch accounts by id, answered in `ids` order, with a row per id asked
    /// for. A repeated id is answered twice.
    ///
    /// An absent id fails the whole read as [`StoreError::NotFound`] naming
    /// that id. A caller that asked for a set is never handed a shorter one and
    /// left to work out which is missing.
    ///
    /// Input order is load-bearing and not a convenience. The account
    /// snapshots of an envelope are built from these rows and hashed into the
    /// content address, so a backend answering in storage order would move every
    /// transfer id it ever wrote.
    async fn get_accounts(&self, ids: &[AccountId]) -> Result<Vec<Account>, StoreError>;
    /// Persist a new account (version 1). A dumb instruction: insert the
    /// account if absent, and return the **number of accounts created**. That
    /// is **1** if this id was newly created, and **0** if an account with this
    /// id was already there. The caller decides what `0` means.
    async fn create_account(&self, account: Account) -> Result<u64, StoreError>;
    /// Return the full version history for an account.
    async fn get_account_history(&self, id: &AccountId) -> Result<Vec<Account>, StoreError>;
    /// List all accounts (latest version of each).
    async fn list_accounts(&self) -> Result<Vec<Account>, StoreError>;
}

/// Posting reads over an immutable posting table plus an index of the live set.
///
/// A posting is written once and never updated, so [`PostingState`] comes from
/// index membership and is not stored. In the index it is spendable. Out of the
/// index, but still in the immutable table, it is spent. Only
/// [`CommitStore::commit_envelope`] moves a posting between the two.
#[async_trait]
pub trait PostingStore: Send + Sync {
    /// Fetch postings by their ids from the immutable table. A consumed (spent)
    /// posting still resolves here, because an immutable row lives forever.
    async fn get_postings(&self, ids: &[PostingId]) -> Result<Vec<Posting>, StoreError>;
    /// Return postings owned by a base account, cut by subaccount, by `scope`
    /// and by derived lifecycle state (see [`PostingFilter`]). `sub == None`
    /// spans every subaccount of `id`; `sub == Some(s)` restricts to that one.
    /// Results are ordered by posting id, so a caller and any pagination on top
    /// see a stable sequence.
    ///
    /// [`PostingScope::Cover`] narrows that set to what posting selection will
    /// actually use, and a backend must satisfy three things for it:
    ///
    /// 1. Answer only the legs whose direction is the direction of the net.
    /// 2. Answer **either** the shortest magnitude-descending prefix whose
    ///    magnitudes reach the magnitude of the net, **or** every eligible leg
    ///    when they reach less than that.
    /// 3. Order the answer by magnitude descending, then by posting id
    ///    ascending.
    ///
    /// Both halves of that order are load-bearing. Selection re-sorts stably
    /// by magnitude, so the posting id is what decides which of two equal legs
    /// an entry consumes, and that decides the content address. A backend that
    /// orders a tie by anything else gives the same intent two transfer ids.
    ///
    /// A prefix is also the whole reason the truncation is safe: every leg left
    /// out is no larger than every leg answered, so the set holds the legs
    /// selection would have taken. And `InsufficientFunds` reports the sum of
    /// every eligible leg, which stays exact because a short answer reaches
    /// selection only when the legs do not cover the net, and then the answer
    /// is the whole eligible set.
    ///
    /// The asset comes from the scope either way, so a cover read answers the
    /// legs of its own net's asset and no other.
    ///
    /// The net is one amount, so the side and the magnitude cannot be stated
    /// apart and cannot disagree.
    ///
    /// The page size a backend reads in is invisible here. A cover names a net
    /// and never a row count.
    async fn get_postings_by_account(
        &self,
        id: i64,
        sub: Option<i64>,
        scope: PostingScope<'_>,
        state: PostingFilter,
    ) -> Result<Vec<Posting>, StoreError>;
    /// Return the derived [`PostingState`] of each id, aligned to the input
    /// order. An id that the immutable table does not hold is `Missing`.
    async fn get_posting_states(&self, ids: &[PostingId]) -> Result<Vec<PostingState>, StoreError>;

    /// Page the whole live index, ordered by posting id, with no account
    /// filter. `after` continues from the last id of the previous page, and
    /// `None` starts at the beginning.
    ///
    /// This is the one read on the trait that no account bounds, and it exists
    /// for the audit walk alone ([ADR-0031]). The walk checks that every live
    /// row is a real posting that no committed envelope has consumed, which is
    /// the claim [ADR-0010] makes about a disposable hot index and that nothing
    /// else asserts. It folds no value, it pages, and it is off the request
    /// path, which is what keeps it inside the rule [ADR-0020] states.
    ///
    /// Ordering by the posting id and not by a clock is what makes the paging
    /// stable: an id is unique, so a page boundary cannot repeat or skip a row.
    ///
    /// [ADR-0010]: https://docs.rs/kuatia/latest/kuatia/
    /// [ADR-0020]: https://docs.rs/kuatia/latest/kuatia/
    /// [ADR-0031]: https://docs.rs/kuatia/latest/kuatia/
    async fn page_live_postings(
        &self,
        after: Option<PostingId>,
        limit: u32,
    ) -> Result<Vec<Posting>, StoreError>;

    /// Sum the live postings of each `(account, asset)` pair, which is the
    /// balance of that account in that asset.
    ///
    /// A backend is allowed to add up money here, and only because it can do so
    /// exactly (ADR-0013). The SQL store folds native
    /// amount columns inside the database, and sends no row per posting to the
    /// caller. An overflow is an error, never a wrap.
    /// Answered in `keys` order, with one balance per key asked for. A key with
    /// no live posting is zero and never absent, because a caller reads a
    /// balance against it either way.
    ///
    /// A group is one account and one asset, so this folds nothing across
    /// accounts and stays account scoped (ADR-0020).
    async fn live_balances(&self, keys: &[(AccountId, AssetId)])
    -> Result<Vec<Amount>, StoreError>;

    /// Count the live postings of one `(account, asset)` pair.
    ///
    /// It counts rows and not money, so it is a plain `COUNT(*)` (ADR-0013).
    /// Compaction asks this before it reads a live set it might not need.
    async fn live_posting_count(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<u64, StoreError>;

    /// Query postings, with the filters and the page window applied.
    async fn query_postings(&self, query: &PostingQuery) -> Result<Page<Posting>, StoreError> {
        // `get_postings_by_account` returns a deterministic id-ordered sequence,
        // so paginating here is stable without an extra sort. A backend that can
        // push the window into its query (e.g. SQL `LIMIT`) overrides this.
        let scope = query
            .asset
            .as_ref()
            .map_or(PostingScope::All, PostingScope::Asset);
        let all = self
            .get_postings_by_account(query.account, query.sub, scope, query.filter)
            .await?;
        Ok(crate::query::paginate(all, query.offset, query.limit))
    }
}

/// Committed transfer reads; the commit transaction is what writes them.
#[async_trait]
pub trait TransferStore: Send + Sync {
    /// Fetch a transfer record by its content-addressed id.
    async fn get_transfer(&self, id: &TransferId) -> Result<Option<TransferRecord>, StoreError>;
    /// Return every transfer the given base account takes part in.
    /// `sub == None` spans every subaccount of `id`; `sub == Some(s)` restricts
    /// to one.
    async fn get_transfers_for_account(
        &self,
        id: i64,
        sub: Option<i64>,
    ) -> Result<Vec<TransferRecord>, StoreError>;

    /// Query transfers, with the filters and the page window applied.
    ///
    /// A backend loads the candidate records, then hands them to
    /// [`filter_transfers`](crate::query::filter_transfers) and
    /// [`paginate`](crate::query::paginate) for the shared time-window/book and
    /// page cut. There is no default, because the load of the candidates
    /// differs by backend. More to the point, an `account == None` query must
    /// get the same answer everywhere: a store-wide scan, and not an error.
    /// Every backend does exactly that.
    async fn query_transfers(
        &self,
        query: &TransferQuery,
    ) -> Result<Page<TransferRecord>, StoreError>;
}

/// The asset registry: what each [`AssetId`] in a posting means.
///
/// A row is written once and never updated, so a reader can cache one for the
/// life of the process and it never goes stale.
#[async_trait]
pub trait AssetStore: Send + Sync {
    /// Register an asset. A dumb instruction: insert it if absent, and return
    /// the **number of assets created**. That is 1 if newly created, and 0 if
    /// this id was already registered. The caller decides what 0 means.
    async fn create_asset(&self, asset: Asset) -> Result<u64, StoreError>;
    /// Fetch assets by id, answered in `ids` order, with a row per id asked
    /// for. A repeated id is answered twice, and an absent id fails the whole
    /// read as [`StoreError::NotFound`] naming that id.
    ///
    /// A balance read needs the precision of its asset to turn a stored integer
    /// into an amount, so this read sits inside the balance path. A per-id loop
    /// there would be a round trip per distinct asset.
    async fn get_assets(&self, ids: &[AssetId]) -> Result<Vec<Asset>, StoreError>;
    /// Fetch one asset by its code, which is unique. `None` rather than
    /// `NotFound`, because a caller that asks by code usually wants to know
    /// whether to register it.
    async fn get_asset_by_code(&self, code: &str) -> Result<Option<Asset>, StoreError>;
    /// List every registered asset.
    async fn list_assets(&self) -> Result<Vec<Asset>, StoreError>;
}

/// Book persistence.
#[async_trait]
pub trait BookStore: Send + Sync {
    /// Create a new book. A dumb instruction: insert the book if absent, and
    /// return the **number of books created**. That is **1** if newly created,
    /// and **0** if a book with this id was already there. The caller decides
    /// what `0` means.
    async fn create_book(&self, book: Book) -> Result<u64, StoreError>;
    /// Fetch a book by id.
    async fn get_book(&self, id: &BookId) -> Result<Book, StoreError>;
    /// List all books.
    async fn list_books(&self) -> Result<Vec<Book>, StoreError>;
}

/// One append-only cache point (ADR-0011). It holds a balance snapshot for one
/// `(account, asset)`, the commit-time watermark it covers, and a monotonic
/// `id`. A cache point is never updated, and a read selects the highest `id`. A
/// disposable, rebuildable accelerator, and never the source of truth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceProjection {
    /// Monotonic cache-point id (a store-minted snowflake). Higher means newer.
    pub id: i64,
    /// Account (base id plus subaccount) this cache point is for.
    pub account: AccountId,
    /// What this cache point caches.
    pub point: BalanceCachePoint,
}

/// The value a cache point holds, before a store mints its id.
///
/// The three amounts are all in the asset of the cache point. They are grouped
/// because an append takes all three and one asset. Three bare [`Amount`]
/// parameters of the same type would let a caller swap two, with no word from
/// the compiler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceCachePoint {
    /// The cached balance. It is the sum of the delta of every committed
    /// transfer for this `(account, asset)`, with a commit time at or before
    /// `watermark`.
    pub balance: Amount,
    /// Gross debit over the same window, as a magnitude. Monotonic: a later
    /// cache point never reports less, because nothing decrements a turnover.
    pub debit_total: Amount,
    /// Gross credit over the same window, as a magnitude, and monotonic for the
    /// same reason.
    pub credit_total: Amount,
    /// Commit-time cutoff (unix millis) the snapshot covers. A read folds in
    /// committed transfers with a commit time strictly greater than this.
    pub watermark: i64,
}

/// Append-only balance cache points (ADR-0011). A disposable, rebuildable read
/// accelerator. The append-only postings stay the source of truth, and the
/// validate-time balance check never reads this. A cache point is only ever
/// appended and never updated. A read takes the one closest to the target time,
/// at or before it, so concurrent appends need no lock.
#[async_trait]
pub trait BalanceProjectionStore: Send + Sync {
    /// Append a new cache point for `(account, asset)`, with a fresh monotonic
    /// `id`. A dumb instruction: it inserts one row, and it never updates a row
    /// that is already there.
    async fn append_balance_projection(
        &self,
        account: &AccountId,
        point: BalanceCachePoint,
    ) -> Result<(), StoreError>;

    /// Fetch, for each `(account, asset)` key, the cache point closest to
    /// `as_of`. That is the one with the largest `watermark` at or before
    /// `as_of`, tie-broken by highest `id`. It is the freshest snapshot a read
    /// as of `as_of` can use that covers no transfer committed after `as_of`.
    /// The caller supplies `as_of`, because the store has no clock, and the
    /// ledger passes the current time by default.
    ///
    /// Answered in `keys` order, with one answer per key. A key with no cache
    /// point at or before `as_of` is `None` in its own slot and never a missing
    /// row: a caller zips its key list against the answer, so a short answer
    /// would shift every key after the absent one onto the wrong balance.
    async fn get_closest_balance_projections(
        &self,
        keys: &[(AccountId, AssetId)],
        as_of: i64,
    ) -> Result<Vec<Option<BalanceProjection>>, StoreError>;
}

// ---------------------------------------------------------------------------
// Atomic commit
// ---------------------------------------------------------------------------

/// Everything one transfer commits, applied in a single store transaction.
///
/// The pure core validates the transfer first, and this request carries the
/// validated effects. The store applies them atomically. It also re-enforces
/// the *stateful* guards inside the transaction: double-spend, and
/// freeze/close. So a concurrent commit or freeze cannot slip between the check
/// and the write. A balance bound is not one of them, because it holds from the
/// content of the envelope (ADR-0034).
pub struct CommitRequest<'a> {
    /// Content-addressed id of the transfer to commit.
    pub transfer_id: TransferId,
    /// Postings to spend (delete from the live set). Empty when no account
    /// that owes a net holds a leg of the side it may consume.
    pub consume: &'a [PostingId],
    /// New postings to insert and activate.
    pub create: &'a [Posting],
    /// The transfer record to persist (envelope + receipt + created_at).
    pub record: TransferRecord,
    /// Owners of the created and consumed postings. They are both the account
    /// index of the transfer, and the set whose freeze, close and floor the
    /// store re-checks.
    pub involved: &'a [AccountId],
    /// The `TransferCommitted` event to append in the same transaction.
    pub event: LedgerEvent,
}

/// Outcome of an atomic [`CommitStore::commit_envelope`]. A domain rejection is
/// an `Ok(Rejected(..))` value, and not a [`StoreError`]. The store reports a
/// typed reason and the ledger maps it, so `StoreError` stays IO-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The transfer was newly applied in this call.
    Committed(Receipt),
    /// The transfer id was already present; nothing changed (idempotent
    /// replay).
    AlreadyCommitted(Receipt),
    /// A stateful guard rejected the commit; nothing was applied.
    Rejected(CommitRejection),
}

/// Outcome of an atomic [`CommitStore::commit_batch`].
///
/// A batch has no id of its own, so a replay is decided per request from the
/// content address each transfer already carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOutcome {
    /// Every request was newly applied in this call, in the order given.
    Committed(Vec<Receipt>),
    /// Every request was already present; nothing changed. This is the retry
    /// after a lost response.
    AlreadyCommitted(Vec<Receipt>),
    /// A stateful guard refused the request at `index`; nothing was applied,
    /// the requests before it included.
    Rejected {
        /// Position in the batch of the request at fault.
        index: usize,
        /// Why that request was refused.
        reason: CommitRejection,
    },
    /// Some requests were already present and some were not, so the batch
    /// describes no single state to reach. An atomic batch cannot produce this
    /// itself: one of these transfers was committed on its own. Nothing was
    /// applied.
    PartialReplay {
        /// Positions of the requests that are already committed.
        already: Vec<usize>,
    },
}

/// Why an atomic commit was refused. Each maps to a typed ledger error.
///
/// Only the state an envelope cannot carry appears here. A balance bound is a
/// rule about which leg an account may create, so the pure core refuses a
/// breach of one before a transaction opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitRejection {
    /// A consumed posting was not live: already spent, absent, or taken by a
    /// concurrent commit. Carries the first id at fault.
    DoubleSpend(PostingId),
    /// An involved account is frozen.
    AccountFrozen(AccountId),
    /// An involved account is closed.
    AccountClosed(AccountId),
}

/// Outcome of an atomic [`CommitStore::commit_transition`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// The version was appended and its event recorded.
    Applied,
    /// The version was already present; the event was ensured (idempotent).
    AlreadyApplied,
    /// The transition was refused; nothing was applied.
    Rejected(TransitionRejection),
}

/// Why an atomic transition was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionRejection {
    /// The account is already closed.
    AlreadyClosed(AccountId),
    /// The head was not at `expected - 1` (a concurrent transition moved it).
    VersionConflict {
        /// The account whose version append was rejected.
        account: AccountId,
        /// The version this call aimed at.
        expected: u64,
    },
}

/// The atomic write boundary: a whole transfer, or a whole account-version
/// transition, applied in one store transaction.
///
/// This is what replaces the multi-primitive reserve → finalize saga and its
/// write-ahead recovery. Each method is all-or-nothing, so a crash leaves no
/// half-applied state to reconcile. The stateful guards are also strict rather
/// than best-effort (ADR-0012, which supersedes the dumb-storage saga recovery).
#[async_trait]
pub trait CommitStore: Send + Sync {
    /// Open one transaction over the store.
    ///
    /// This is the only method of the commit path a backend has to write. The
    /// three methods below are the sequence, and they are the same sequence
    /// for every backend. So each one is provided here, and copied into no
    /// implementation. A backend with a cheaper way to apply a whole transfer,
    /// a sharded one for instance, can still override them (ADR-0012 keeps
    /// that route open).
    async fn begin(&self) -> Result<Box<dyn LedgerTx + '_>, StoreError>;

    /// Commit a validated transfer atomically. It spends `consume`, inserts and
    /// activates `create`, stores the transfer indexed under `involved`, and
    /// appends `event`. All of that is one transaction, which re-checks
    /// double-spend and freeze/close inside itself, and which reads no balance
    /// (ADR-0034).
    ///
    /// The transaction is committed only when the whole sequence applies. Every
    /// other outcome drops it, and a drop is a rollback, so a rejection leaves
    /// nothing behind.
    async fn commit_envelope(&self, req: CommitRequest<'_>) -> Result<CommitOutcome, StoreError> {
        let mut tx = self.begin().await?;
        let outcome = apply_envelope(tx.as_mut(), &req).await?;
        if matches!(outcome, CommitOutcome::Committed(_)) {
            tx.commit().await?;
        }
        Ok(outcome)
    }

    /// Commit several validated transfers atomically, applied in the order
    /// given, in one transaction.
    ///
    /// The order is the point. Request `k` sees what requests `0` to `k-1`
    /// wrote, so it can consume a posting an earlier request created. The
    /// consumed posting still names a row the transaction wrote first. That is
    /// how a caller funds an account and spends from it without two commits
    /// and without a compensating unwind.
    ///
    /// Every guard stays per request, because each request is its own journal
    /// entry. One balance read at the end would pass a breach in the middle.
    /// The transaction is committed only when every request applies, so a
    /// refused request leaves nothing behind, the requests before it included.
    async fn commit_batch(&self, reqs: Vec<CommitRequest<'_>>) -> Result<BatchOutcome, StoreError> {
        let mut tx = self.begin().await?;
        let outcome = apply_batch(tx.as_mut(), &reqs).await?;
        if matches!(outcome, BatchOutcome::Committed(_)) {
            tx.commit().await?;
        }
        Ok(outcome)
    }

    /// Apply one account-version transition atomically. It appends `next` (a
    /// version bump with flags flipped) and its lifecycle `event` in one
    /// transaction. It also guards the version chain and a closed account.
    ///
    /// An already-applied transition still commits, because it appends the
    /// event that a lost response can drop.
    async fn commit_transition(
        &self,
        next: Account,
        event: LedgerEvent,
    ) -> Result<TransitionOutcome, StoreError> {
        let mut tx = self.begin().await?;
        let outcome = apply_transition(tx.as_mut(), &next, &event).await?;
        if !matches!(outcome, TransitionOutcome::Rejected(_)) {
            tx.commit().await?;
        }
        Ok(outcome)
    }
}

// ---------------------------------------------------------------------------
// Composite trait
// ---------------------------------------------------------------------------

/// The async storage abstraction, which composes all the sub-traits.
pub trait Store:
    AccountStore
    + PostingStore
    + TransferStore
    + CommitStore
    + EventStore
    + AssetStore
    + BookStore
    + BalanceProjectionStore
{
}

impl<
    T: AccountStore
        + PostingStore
        + TransferStore
        + CommitStore
        + EventStore
        + AssetStore
        + BookStore
        + BalanceProjectionStore,
> Store for T
{
}
