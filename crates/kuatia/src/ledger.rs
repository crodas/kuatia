//! The async ledger resource, which is the entry point a caller starts from.
//!
//! [`Ledger`] is one type over a single [`Store`]. Its methods are grouped into
//! sibling modules by concern, so the deep commit engine does not sit buried
//! among shallow query re-exports:
//!
//! - `commit`: the commit engine (resolve, validate, atomic apply, reverse).
//!   This is what a ledger fundamentally *is*.
//! - `lifecycle`: account create, freeze, unfreeze, close.
//! - `asset`: the asset registry and its process-lifetime cache.
//! - `balance`: per-subaccount balance queries.
//! - `query`: read-only queries and book CRUD (thin `Store` pass-throughs that
//!   relabel `StoreError` as [`LedgerError`]).
//! - `connect`: how to open the SQL backend, under the `sql` feature.
//!
//! The inflight-hold API is a further cluster, in [`crate::inflight`].

use std::collections::HashMap;
use std::sync::Arc;

use kuatia_types::{Asset, AssetId};
use tokio::sync::RwLock;

use kuatia_storage::store::Store;

use crate::error::LedgerError;

mod asset;
mod balance;
mod commit;
mod compaction;
#[cfg(feature = "sql")]
mod connect;
mod lifecycle;
mod projection;
mod query;
mod transition;
mod verify;

pub use balance::SubAccountBalance;
pub use commit::MAX_BATCH_TRANSFERS;
pub use projection::Projection;
pub use verify::{Finding, VerifyReport};

/// Default grace window (milliseconds) for the balance projection watermark. It
/// is how far behind live a snapshot can advance, and it allows for the
/// commit-to-visibility lag. See ADR-0011.
pub const DEFAULT_PROJECTION_GRACE_MS: i64 = 60_000;

/// Default number of credits and debits that must accrue for a
/// `(account, asset)` since its latest cache point, before a read appends a new
/// one. See ADR-0011.
pub const DEFAULT_SNAPSHOT_INTERVAL: u64 = 128;

/// Default number of live postings one `(account, asset)` must hold before the
/// projection's background task compacts them into one. See ADR-0021.
pub const DEFAULT_COMPACTION_THRESHOLD: u64 = 128;

/// Default cap on how many live postings one compaction consumes, which keeps
/// the commit transaction bounded on an account nobody compacted for a long
/// time. See ADR-0021.
pub const DEFAULT_COMPACTION_LIMIT: usize = 512;

/// How the balance projection maintains itself (ADR-0011). One type, because
/// these tune the cache alone. Correctness never depends on them, so a caller
/// can ignore them entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectionConfig {
    /// How far behind live (ms) the watermark of a new cache point sits, which
    /// also debounces the background append.
    pub grace_ms: i64,
    /// Credits and debits that must accrue since the latest cache point, before
    /// a read appends a new one. A smaller value snapshots more often, which
    /// shortens a read tail and adds rows.
    pub snapshot_interval: u64,
    /// Live postings one `(account, asset)` must hold before the same
    /// background task compacts them (ADR-0021). `0` leaves compaction to
    /// [`Ledger::compact`] alone.
    pub compaction_threshold: u64,
    /// Most live postings one compaction consumes. Repeated runs converge, so
    /// this bounds a single transaction and not the end state.
    pub compaction_limit: usize,
}

impl Default for ProjectionConfig {
    fn default() -> Self {
        Self {
            grace_ms: DEFAULT_PROJECTION_GRACE_MS,
            snapshot_interval: DEFAULT_SNAPSHOT_INTERVAL,
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            compaction_limit: DEFAULT_COMPACTION_LIMIT,
        }
    }
}

/// Return the current time as Unix milliseconds.
pub(crate) fn now_millis() -> Result<i64, LedgerError> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| LedgerError::Overflow)?
        .as_millis() as i64)
}

/// The async ledger resource, which composes the commit pipeline.
///
/// A clone is another handle on the same store and the same asset cache, which
/// is what lets a background task own one (see
/// [`ProjectionConfig::compaction_threshold`]).
#[derive(Clone)]
pub struct Ledger {
    store: Arc<dyn Store>,
    projection: ProjectionConfig,
    /// Registry rows are immutable, so a hit never goes stale and the cache
    /// needs no invalidation.
    assets: Arc<RwLock<HashMap<AssetId, Arc<Asset>>>>,
}

impl Ledger {
    /// Create a new ledger backed by the given store.
    pub fn new(store: impl Store + 'static) -> Self {
        Self {
            store: Arc::new(store),
            projection: ProjectionConfig::default(),
            assets: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Tune how the balance projection maintains itself. Cache behaviour only,
    /// and the defaults suit any ledger that does not measure its read latency.
    pub fn with_projection_config(mut self, projection: ProjectionConfig) -> Self {
        self.projection = projection;
        self
    }

    /// The maintenance surface of the balance projection, kept off the balance
    /// reads because nothing here answers what an account holds.
    pub fn projection(&self) -> Projection<'_> {
        Projection::new(self)
    }

    /// Returns a reference to the store below.
    pub fn store(&self) -> &dyn Store {
        self.store.as_ref()
    }
}
