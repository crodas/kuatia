//! The balance projection's maintenance surface (ADR-0019).
//!
//! Kept apart from the balance reads in [`balance`](super::balance) because
//! nothing here answers what an account holds: these operations manage the
//! disposable cache that makes those reads fast.

use kuatia_core::{AccountId, AssetId};

use super::Ledger;
use super::balance::append_cache_point;
use crate::error::LedgerError;

/// Maintenance operations on the balance projection, from
/// [`Ledger::projection`](Ledger::projection).
pub struct Projection<'a> {
    ledger: &'a Ledger,
}

impl<'a> Projection<'a> {
    pub(super) fn new(ledger: &'a Ledger) -> Self {
        Self { ledger }
    }

    /// Append a cache point for one `(account, asset)` now, folding up to
    /// `now - grace`, whether or not one is due.
    ///
    /// Reads already append lazily in the background, so a caller needs this
    /// only to pin a snapshot at a chosen moment, as an audit or a test does.
    /// Append-only: a repeat inside the same grace-adjusted millisecond adds
    /// nothing, since that watermark is already covered.
    pub async fn append_cache_point(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<(), LedgerError> {
        append_cache_point(
            self.ledger.store(),
            self.ledger.projection.grace_ms,
            0,
            0,
            account,
            self.ledger.asset_by_id(asset).await?,
        )
        .await
    }
}
