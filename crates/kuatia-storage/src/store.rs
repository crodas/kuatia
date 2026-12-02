//! Storage abstraction separating the pure decision logic from IO.
//!
//! The [`Store`] trait composes focused sub-traits. Every posting and
//! account-version write goes through [`CommitStore`], which applies a whole
//! transfer or a whole transition in one transaction (ADR-0023), so no caller
//! can leave half of one applied.
//! - [`AccountStore`]: account creation and version reads
//! - [`PostingStore`]: posting reads and the live balance
//! - [`TransferStore`]: committed transfer reads
//! - [`CommitStore`]: the atomic commit boundary (ADR-0023)
//! - [`EventStore`]: the ledger event log
//! - [`AssetStore`]: the asset registry
//! - [`BookStore`]: book persistence
//! - [`BalanceProjectionStore`]: the cached balance projection (ADR-0019)

use async_trait::async_trait;
use kuatia_types::internals::Cent;
use kuatia_types::{
    Account, AccountId, Amount, Asset, AssetId, Book, BookId, Envelope, Posting, PostingFilter,
    PostingId, PostingState, Receipt, TransferId, ValueDate,
};

use crate::error::StoreError;
use crate::events::{EventStore, LedgerEvent};

/// Pairs a committed transfer with its receipt.
#[derive(Debug, Clone)]
pub struct TransferRecord {
    /// The envelope that was committed.
    pub envelope: Envelope,
    /// The receipt proving commitment.
    pub receipt: Receipt,
    /// Unix milliseconds when this record was created.
    pub created_at: i64,
}

/// Pagination and filtering parameters for posting queries.
#[derive(Debug, Clone)]
pub struct PostingQuery {
    /// Filter to postings owned by this base account.
    pub account: i64,
    /// Restrict to one subaccount; `None` spans every subaccount of `account`.
    pub sub: Option<i64>,
    /// Filter by asset.
    pub asset: Option<AssetId>,
    /// Filter by derived lifecycle state.
    pub filter: PostingFilter,
    /// Max results to return.
    pub limit: Option<u32>,
    /// Number of results to skip.
    pub offset: Option<u32>,
}

/// Pagination and filtering parameters for transfer queries.
#[derive(Debug, Clone, Default)]
pub struct TransferQuery {
    /// Filter to transfers involving this base account.
    pub account: Option<i64>,
    /// Restrict to one subaccount; `None` spans every subaccount of `account`.
    pub sub: Option<i64>,
    /// Inclusive lower bound on commit time (unix millis).
    pub from_ts: Option<i64>,
    /// Exclusive upper bound on commit time (unix millis).
    pub to_ts: Option<i64>,
    /// Inclusive lower bound on the value date. Separate from `from_ts`
    /// because an entry can be booked in one period and valued in another, and
    /// a report asks for one or the other, never both at once.
    pub from_value_date: Option<ValueDate>,
    /// Exclusive upper bound on the value date.
    pub to_value_date: Option<ValueDate>,
    /// Filter by book.
    pub book: Option<BookId>,
    /// Max results to return.
    pub limit: Option<u32>,
    /// Number of results to skip.
    pub offset: Option<u32>,
}

/// A page of results with total count for pagination.
///
/// The pagination contract every backend implements: `items` is the page cut by
/// the query's `(offset, limit)` window, and `total` is the count of all matching
/// rows *ignoring* that window. In-memory backends satisfy it via
/// [`paginate`](crate::query::paginate); a SQL backend via `LIMIT`/`OFFSET` plus a
/// separate `COUNT(*)`.
#[derive(Debug, Clone)]
pub struct Page<T> {
    /// The items in this page (the `(offset, limit)` window).
    pub items: Vec<T>,
    /// Count of all matching rows, before the page window is applied.
    pub total: u64,
}

// ---------------------------------------------------------------------------
// Sub-traits
// ---------------------------------------------------------------------------

/// Account creation and version reads; a version is only ever appended by
/// [`CommitStore::commit_transition`].
#[async_trait]
pub trait AccountStore: Send + Sync {
    /// Fetch a single account by id.
    async fn get_account(&self, id: &AccountId) -> Result<Account, StoreError>;
    /// Fetch multiple accounts by id.
    async fn get_accounts(&self, ids: &[AccountId]) -> Result<Vec<Account>, StoreError>;
    /// Persist a new account (version 1). A dumb instruction: insert the account
    /// if absent and return the **number of accounts created** — **1** if this id
    /// was newly created, **0** if an account with this id already existed. The
    /// caller decides what `0` means.
    async fn create_account(&self, account: Account) -> Result<u64, StoreError>;
    /// Return the full version history for an account.
    async fn get_account_history(&self, id: &AccountId) -> Result<Vec<Account>, StoreError>;
    /// List all accounts (latest version of each).
    async fn list_accounts(&self) -> Result<Vec<Account>, StoreError>;
}

/// Posting reads over an immutable posting table plus an index of the live set.
///
/// A posting is written once and never updated, so [`PostingState`] is derived
/// from index membership rather than stored: in the index it is spendable, and
/// out of it (but still in the immutable table) it is spent. Only
/// [`CommitStore::commit_envelope`] moves a posting between the two.
#[async_trait]
pub trait PostingStore: Send + Sync {
    /// Fetch postings by their ids from the immutable table. Consumed (spent)
    /// postings still resolve here — immutable rows persist forever.
    async fn get_postings(&self, ids: &[PostingId]) -> Result<Vec<Posting>, StoreError>;
    /// Return postings owned by a base account, filtered by subaccount, asset,
    /// and derived lifecycle state (see [`PostingFilter`]). `sub == None` spans
    /// every subaccount of `id`; `sub == Some(s)` restricts to that one. Results
    /// are ordered by posting id, so callers and pagination built on top see a
    /// stable sequence.
    async fn get_postings_by_account(
        &self,
        id: i64,
        sub: Option<i64>,
        asset: Option<&AssetId>,
        filter: PostingFilter,
    ) -> Result<Vec<Posting>, StoreError>;
    /// Return the derived [`PostingState`] of each id, aligned to the input
    /// order. An id absent from the immutable table is `Missing`.
    async fn get_posting_states(&self, ids: &[PostingId]) -> Result<Vec<PostingState>, StoreError>;

    /// Sum the live postings of one `(account, asset)` pair: the account's
    /// balance in that asset.
    ///
    /// The one place a backend is allowed to add up money itself, and only
    /// because it can do so exactly (ADR-0024): the SQL store folds native
    /// amount columns inside the database rather than shipping one row per
    /// posting to the caller. An overflow is an error, never a wrap.
    async fn live_balance(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Amount, StoreError>;

    /// Query postings with filtering and pagination.
    async fn query_postings(&self, query: &PostingQuery) -> Result<Page<Posting>, StoreError> {
        // `get_postings_by_account` returns a deterministic id-ordered sequence,
        // so paginating here is stable without an extra sort. A backend that can
        // push the window into its query (e.g. SQL `LIMIT`) overrides this.
        let all = self
            .get_postings_by_account(query.account, query.sub, query.asset.as_ref(), query.filter)
            .await?;
        Ok(crate::query::paginate(all, query.offset, query.limit))
    }
}

/// Committed transfer reads; the commit transaction is what writes them.
#[async_trait]
pub trait TransferStore: Send + Sync {
    /// Fetch a transfer record by its content-addressed id.
    async fn get_transfer(&self, id: &TransferId) -> Result<Option<TransferRecord>, StoreError>;
    /// Return all transfers involving the given base account. `sub == None`
    /// spans every subaccount of `id`; `sub == Some(s)` restricts to one.
    async fn get_transfers_for_account(
        &self,
        id: i64,
        sub: Option<i64>,
    ) -> Result<Vec<TransferRecord>, StoreError>;

    /// Query transfers with filtering and pagination.
    ///
    /// A backend loads the candidate records, then hands them to
    /// [`filter_transfers`](crate::query::filter_transfers) and
    /// [`paginate`](crate::query::paginate) for the shared time-window/book and
    /// page cut. There is no default because loading candidates differs by
    /// backend and, crucially, an `account == None` query must be answered the
    /// same way everywhere: a store-wide scan, not an error. Every backend does
    /// exactly that.
    async fn query_transfers(
        &self,
        query: &TransferQuery,
    ) -> Result<Page<TransferRecord>, StoreError>;
}

/// The asset registry: what each [`AssetId`] in a posting means.
///
/// A row is written once and never updated, so a reader can cache one for the
/// life of the process without going stale.
#[async_trait]
pub trait AssetStore: Send + Sync {
    /// Register an asset. A dumb instruction: insert it if absent and return
    /// the **number of assets created**, 1 if newly created and 0 if this id
    /// was already registered. The caller decides what 0 means.
    async fn create_asset(&self, asset: Asset) -> Result<u64, StoreError>;
    /// Fetch one asset by id.
    async fn get_asset(&self, id: &AssetId) -> Result<Asset, StoreError>;
    /// Fetch one asset by its code, which is unique. `None` rather than
    /// `NotFound`, because the caller asking by code is usually deciding
    /// whether to register it.
    async fn get_asset_by_code(&self, code: &str) -> Result<Option<Asset>, StoreError>;
    /// List every registered asset.
    async fn list_assets(&self) -> Result<Vec<Asset>, StoreError>;
}

/// Book persistence.
#[async_trait]
pub trait BookStore: Send + Sync {
    /// Create a new book. A dumb instruction: insert the book if absent and
    /// return the **number of books created** — **1** if newly created, **0** if
    /// a book with this id already existed. The caller decides what `0` means.
    async fn create_book(&self, book: Book) -> Result<u64, StoreError>;
    /// Fetch a book by id.
    async fn get_book(&self, id: &BookId) -> Result<Book, StoreError>;
    /// List all books.
    async fn list_books(&self) -> Result<Vec<Book>, StoreError>;
}

/// One append-only cache point (ADR-0019): a balance snapshot for one
/// `(account, asset)` and the commit-time watermark it covers, tagged with a
/// monotonic `id`. Cache points are never updated; a read selects the highest
/// `id`. A disposable, rebuildable accelerator, never the source of truth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceProjection {
    /// Monotonic cache-point id (a store-minted snowflake). Higher means newer.
    pub id: i64,
    /// Account (base id plus subaccount) this cache point is for.
    pub account: AccountId,
    /// Cached balance, carrying the asset it is in: the sum of every committed
    /// transfer's delta for this `(account, asset)` with commit time at or
    /// before `watermark`.
    pub balance: Amount,
    /// Commit-time cutoff (unix millis) the snapshot covers. A read folds in
    /// committed transfers with a commit time strictly greater than this.
    pub watermark: i64,
}

/// Append-only balance cache points (ADR-0019). A disposable, rebuildable read
/// accelerator; the append-only postings stay the source of truth, and this is
/// never consulted for the validate-time overdraft check. Cache points are only
/// ever appended (never updated), and a read takes the one closest to (at or
/// before) the target time, so concurrent appends need no lock.
#[async_trait]
pub trait BalanceProjectionStore: Send + Sync {
    /// Append a new cache point for `(account, asset)`, minting a fresh monotonic
    /// `id`. A dumb instruction: it inserts one row and never updates an existing
    /// one.
    async fn append_balance_projection(
        &self,
        account: &AccountId,
        balance: Amount,
        watermark: i64,
    ) -> Result<(), StoreError>;

    /// Fetch the cache point for `(account, asset)` closest to `as_of`: the one
    /// with the largest `watermark` at or before `as_of` (tie-broken by highest
    /// `id`). This is the freshest snapshot a read as of `as_of` may use without
    /// covering transfers committed after `as_of`. Returns `None` if no cache
    /// point is at or before `as_of`. The caller supplies `as_of` (the store has
    /// no clock); the ledger passes the current time by default.
    async fn get_closest_balance_projection(
        &self,
        account: &AccountId,
        asset: &AssetId,
        as_of: i64,
    ) -> Result<Option<BalanceProjection>, StoreError>;
}

// ---------------------------------------------------------------------------
// Atomic commit
// ---------------------------------------------------------------------------

/// Everything one transfer commits, applied in a single store transaction.
///
/// The pure core validates the transfer first; this request carries the
/// validated effects. The store applies them atomically and re-enforces the
/// three *stateful* guards inside the transaction (double-spend, freeze/close,
/// overdraft floor), so a concurrent commit or freeze cannot slip between the
/// check and the write.
pub struct CommitRequest<'a> {
    /// Content-addressed id of the transfer being committed.
    pub transfer_id: TransferId,
    /// Postings to spend (delete from the live set). Empty for a deposit.
    pub consume: &'a [PostingId],
    /// New postings to insert and activate.
    pub create: &'a [Posting],
    /// The transfer record to persist (envelope + receipt + created_at).
    pub record: TransferRecord,
    /// Owners of the created and consumed postings: both the transfer's account
    /// index and the set whose freeze/close/floor the store re-checks.
    pub involved: &'a [AccountId],
    /// The `TransferCommitted` event to append in the same transaction.
    pub event: LedgerEvent,
}

/// Outcome of an atomic [`CommitStore::commit_envelope`]. A domain rejection is
/// an `Ok(Rejected(..))` value, not a [`StoreError`]: the store reports a typed
/// reason and the ledger maps it, keeping `StoreError` IO-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The transfer was newly applied in this call.
    Committed(Receipt),
    /// The transfer id was already present; nothing changed (idempotent replay).
    AlreadyCommitted(Receipt),
    /// A stateful guard rejected the commit; nothing was applied.
    Rejected(CommitRejection),
}

/// Why an atomic commit was refused. Each maps to a typed ledger error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitRejection {
    /// A consumed posting was not live (already spent, missing, or taken by a
    /// concurrent commit). Carries the first offending id.
    DoubleSpend(PostingId),
    /// An involved account is frozen.
    AccountFrozen(AccountId),
    /// An involved account is closed.
    AccountClosed(AccountId),
    /// The projected balance of an overdraft-forbidding account would go
    /// negative.
    OverdraftExceeded {
        /// The account that would be overdrawn.
        account: AccountId,
        /// The asset involved.
        asset: AssetId,
        /// The negative balance that would result.
        projected: Cent,
    },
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
        /// The version this attempt targeted.
        expected: u64,
    },
}

/// The atomic write boundary: a whole transfer, or a whole account-version
/// transition, applied in one store transaction.
///
/// This is what replaces the multi-primitive reserve → finalize saga and its
/// write-ahead recovery: because each method is all-or-nothing, a crash leaves
/// no half-applied state to reconcile, and the stateful guards are strict rather
/// than best-effort (ADR-0023, superseding ADR-0003).
#[async_trait]
pub trait CommitStore: Send + Sync {
    /// Commit a validated transfer atomically. Spends `consume`, inserts and
    /// activates `create`, stores the transfer indexed under `involved`, and
    /// appends `event` — all in one transaction, re-checking double-spend,
    /// freeze/close, and the overdraft floor inside it.
    async fn commit_envelope(&self, req: CommitRequest<'_>) -> Result<CommitOutcome, StoreError>;

    /// Apply one account-version transition atomically: append `next` (a version
    /// bump with flags flipped) and its lifecycle `event` in one transaction,
    /// guarding the version chain and a closed account.
    async fn commit_transition(
        &self,
        next: Account,
        event: LedgerEvent,
    ) -> Result<TransitionOutcome, StoreError>;
}

// ---------------------------------------------------------------------------
// Composite trait
// ---------------------------------------------------------------------------

/// Async storage abstraction composing all sub-traits.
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
