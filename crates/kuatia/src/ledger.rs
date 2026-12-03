//! The async ledger resource -- the primary entry point for callers.
//!
//! [`Ledger`] is one type over a single [`Store`]. Its methods are grouped into
//! sibling modules by concern, so the deep commit engine is not buried among
//! shallow query re-exports:
//!
//! - `commit`: the commit engine (resolve, validate, atomic apply, reverse).
//!   This is what a ledger fundamentally *is*.
//! - `lifecycle`: account create, freeze, unfreeze, close.
//! - `asset`: the asset registry and its process-lifetime cache.
//! - `balance`: per-subaccount balance queries.
//! - `query`: read-only queries and book CRUD (thin `Store` pass-throughs that
//!   relabel `StoreError` as [`LedgerError`]).
//! - `connect`: opening the SQL backend, under the `sql` feature.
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
#[cfg(feature = "sql")]
mod connect;
mod lifecycle;
mod projection;
mod query;
mod transition;

pub use balance::SubAccountBalance;
pub use projection::Projection;

/// Default grace window (milliseconds) for the balance projection watermark: how
/// far behind live a snapshot is allowed to advance, covering commit-to-visibility
/// lag. See ADR-0019.
pub const DEFAULT_PROJECTION_GRACE_MS: i64 = 60_000;

/// Default number of credits/debits that must accrue for a `(account, asset)`
/// since its latest cache point before a read appends a new one. See ADR-0019.
pub const DEFAULT_SNAPSHOT_INTERVAL: u64 = 128;

/// How the balance projection maintains itself (ADR-0019). Grouped into one type
/// because these only tune the cache: correctness never depends on them, so a
/// caller can ignore them entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectionConfig {
    /// How far behind live (ms) a new cache point's watermark sits, which also
    /// debounces the background append.
    pub grace_ms: i64,
    /// Credits/debits that must accrue since the latest cache point before a
    /// read appends a new one. Smaller snapshots more often: shorter read tails,
    /// more rows.
    pub snapshot_interval: u64,
}

impl Default for ProjectionConfig {
    fn default() -> Self {
        Self {
            grace_ms: DEFAULT_PROJECTION_GRACE_MS,
            snapshot_interval: DEFAULT_SNAPSHOT_INTERVAL,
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

/// Async ledger resource composing the commit pipeline.
pub struct Ledger {
    store: Arc<dyn Store>,
    projection: ProjectionConfig,
    /// Registry rows are immutable, so a hit never goes stale and the cache
    /// needs no invalidation.
    assets: RwLock<HashMap<AssetId, Arc<Asset>>>,
}

impl Ledger {
    /// Create a new ledger backed by the given store.
    pub fn new(store: impl Store + 'static) -> Self {
        Self {
            store: Arc::new(store),
            projection: ProjectionConfig::default(),
            assets: RwLock::new(HashMap::new()),
        }
    }

    /// Tune how the balance projection maintains itself. Cache behaviour only;
    /// the defaults suit any ledger that is not measuring its read latency.
    pub fn with_projection_config(mut self, projection: ProjectionConfig) -> Self {
        self.projection = projection;
        self
    }

    /// The balance projection's maintenance surface, kept off the balance reads
    /// because nothing here answers what an account holds.
    pub fn projection(&self) -> Projection<'_> {
        Projection::new(self)
    }

    /// Returns a reference to the underlying store.
    pub fn store(&self) -> &dyn Store {
        self.store.as_ref()
    }
}
