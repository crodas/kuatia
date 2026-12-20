//! Compaction: fold the live postings of one `(account, asset)` into one.
//!
//! An account that permits overdraft accumulates postings nothing consumes. A
//! deposit nets to zero on the boundary account, so selection never visits it.
//! Selection ignores a debit posting anyway. Its live set therefore only
//! grows, and every read that sums or lists it pays for the growth.
//!
//! The fold itself is pure (`kuatia_core::compaction`). Here the ledger reads
//! the live set and commits the envelope through the one commit path. So a
//! compaction is an ordinary journal entry with a content address, and the
//! double-spend guard protects it like any other.

use kuatia_core::plan_compaction;
use kuatia_storage::store::PostingScope;
use kuatia_types::{AccountId, AssetId, PostingFilter, Receipt};
use tracing::instrument;

use super::Ledger;
use crate::error::LedgerError;

impl Ledger {
    /// Fold the live postings of one `(account, asset)` into a single posting of
    /// their net sum, and return the receipt of the entry that did it.
    ///
    /// The net is the same money, so no balance read moves. `None` means there
    /// was nothing to gain, which is fewer than two live postings. At most
    /// [`ProjectionConfig::compaction_limit`](crate::ledger::ProjectionConfig::compaction_limit)
    /// postings fold in one call, so a neglected account converges over several.
    ///
    /// # Errors
    ///
    /// A concurrent spend of a posting this fold chose returns
    /// [`LedgerError::DoubleSpend`]: the money is untouched, and a later call
    /// folds what is left.
    pub async fn compact(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
    ) -> Result<Option<Receipt>, LedgerError> {
        self.compact_of(&account.try_into().map_err(Into::into)?, &asset.into())
            .await
    }

    #[instrument(skip(self), name = "ledger.compact")]
    async fn compact_of(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Option<Receipt>, LedgerError> {
        let live = self
            .store
            .get_postings_by_account(
                account.id,
                Some(account.sub),
                PostingScope::Asset(asset),
                PostingFilter::Live,
            )
            .await?;
        let book = self.get_account(*account).await?.book;
        let Some(envelope) = plan_compaction(&live, book, self.projection.compaction_limit)? else {
            return Ok(None);
        };
        Ok(Some(self.commit_envelope(envelope).await?))
    }

    /// Compact when the live set grows past
    /// [`ProjectionConfig::compaction_threshold`](crate::ledger::ProjectionConfig::compaction_threshold).
    /// It counts the rows before it reads any.
    ///
    /// The count is one `COUNT(*)`, and the threshold is what keeps this off
    /// an account that has nothing to fold.
    pub(super) async fn compact_if_fragmented(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Option<Receipt>, LedgerError> {
        let threshold = self.projection.compaction_threshold;
        if threshold == 0 {
            return Ok(None);
        }
        if self.store.live_posting_count(account, asset).await? < threshold {
            return Ok(None);
        }
        self.compact_of(account, asset).await
    }
}
