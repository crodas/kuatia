//! Posting records and their derived lifecycle state.

use crate::ids::{AccountId, AssetId, PostingId};
use kuatia_money::Cent;
use serde::{Deserialize, Serialize};

/// Which postings a read returns, by derived state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PostingFilter {
    /// The unspent, balance-bearing set: present in the live index.
    Live,
    /// Every posting ever created, including spent ones.
    All,
}

/// The derived state of a single [`Posting`]: liveness is index membership, so
/// a posting is spendable or spent and never both, with no state in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PostingState {
    /// In the live index: spendable, and counts toward balance.
    Live,
    /// In the immutable table only: consumed by a committed transfer.
    Spent,
    /// Not present in the immutable table at all.
    Missing,
}

/// A signed amount of one asset, owned by exactly one account.
///
/// A positive posting is value controlled by the account; a negative posting is
/// an offset position (issuance, external flow, overdraft, or system balancing).
/// Negative postings are allowed on any account except one that forbids
/// overdraft (carries [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`](crate::AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT)).
///
/// A `Posting` is an immutable record: once created it is never updated. Its
/// state is not a field here; it is derived from live-index membership (see
/// [`PostingState`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posting {
    /// Unique identifier derived from the creating transfer.
    pub id: PostingId,
    /// The account (subaccount) that owns this posting.
    pub owner: AccountId,
    /// The asset this posting denominates.
    pub asset: AssetId,
    /// Signed: positive = value controlled by the account, negative = offset position.
    pub value: Cent,
}

impl Posting {
    /// Construct a posting record.
    pub fn new(id: PostingId, owner: AccountId, asset: AssetId, value: Cent) -> Self {
        Self {
            id,
            owner,
            asset,
            value,
        }
    }
}

/// A posting to be created — carries no id yet because the [`PostingId`] depends
/// on the [`TransferId`](crate::TransferId), which is computed during validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPosting {
    /// The account (subaccount) that will own the created posting.
    pub owner: AccountId,
    /// The asset this posting denominates.
    pub asset: AssetId,
    /// Signed amount: positive = value controlled by the account, negative = offset position.
    pub value: Cent,
    /// Provenance — who funded this posting. Descriptive only: it is excluded
    /// from the content-address preimage (see [`NewPosting`]'s `ToBytes`), so it
    /// does not affect the [`TransferId`](crate::TransferId) or the idempotency
    /// key. Persisted on the envelope record for audit, not on the stored
    /// [`Posting`].
    pub payer: Option<AccountId>,
}
