//! The balance projection's maintenance surface (ADR-0013).
//!
//! Kept apart from the balance reads in [`balance`](super::balance), because
//! nothing here answers what an account holds. These operations manage the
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

    /// Append a cache point for one `(account, asset)` now, with the fold up to
    /// `now - grace`, whether one is due or not.
    ///
    /// A read already appends lazily in the background. So a caller needs this
    /// only to pin a snapshot at a chosen moment, the way an audit or a test
    /// does. Append-only: a repeat inside the same grace-adjusted millisecond
    /// adds nothing, because that watermark is already covered.
    pub async fn append_cache_point(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
    ) -> Result<(), LedgerError> {
        append_cache_point(
            self.ledger.store(),
            self.ledger.projection.grace_ms,
            0,
            0,
            &account.try_into().map_err(Into::into)?,
            self.ledger.asset_by_id(asset).await?,
        )
        .await
    }
}
