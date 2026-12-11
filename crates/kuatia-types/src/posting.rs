//! Posting records and their derived lifecycle state.

use crate::amount::Amount;
use crate::ids::{AccountId, AssetId, PostingId};
use serde::{Deserialize, Serialize};

/// Which postings a read returns, by derived state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PostingFilter {
    /// The unspent set that carries the balance: present in the live index.
    Live,
    /// Every posting ever created, the spent ones too.
    All,
}

/// The derived state of a single [`Posting`]. Liveness is index membership, so
/// a posting is spendable or spent, never both, and nothing in between.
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
/// A positive posting is value the account controls. A negative posting is an
/// offset position: an issuance, an external flow, an overdraft, or a system
/// counter-entry. A negative posting is allowed on any account except one that
/// forbids overdraft, which carries
/// [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`](crate::AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT).
///
/// A `Posting` is an immutable record: once created it is never updated. Its
/// state is no field here. It comes from live-index membership instead (see
/// [`PostingState`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posting {
    /// Unique identifier, derived from the transfer that created it.
    pub id: PostingId,
    /// The account (subaccount) that owns this posting.
    pub owner: AccountId,
    /// What the account holds here, with the asset it is denominated in.
    /// Signed: positive is value the account controls, and negative is an
    /// offset position.
    pub amount: Amount,
}

impl Posting {
    /// Construct a posting record.
    pub fn new(id: PostingId, owner: impl Into<AccountId>, amount: Amount) -> Self {
        Self {
            id,
            owner: owner.into(),
            amount,
        }
    }

    /// The asset this posting denominates, which is what storage and the
    /// content address carry.
    pub fn asset(&self) -> AssetId {
        self.amount.asset_id()
    }
}

/// A posting to create. It carries no id yet, because the [`PostingId`] depends
/// on the [`TransferId`](crate::TransferId), which validation computes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPosting {
    /// The account (subaccount) that will own the created posting.
    pub owner: AccountId,
    /// What the posting will hold. Signed: positive is value the account
    /// controls, negative an offset position.
    pub amount: Amount,
    /// Provenance: who funded this posting. Descriptive only. The
    /// content-address preimage leaves it out (see the `ToBytes` of
    /// [`NewPosting`]), so it affects neither the
    /// [`TransferId`](crate::TransferId) nor the idempotency key. It is
    /// persisted on the envelope record for an audit, and not on the stored
    /// [`Posting`].
    pub payer: Option<AccountId>,
}

impl NewPosting {
    /// The asset this posting denominates, which is what storage and the
    /// content address carry.
    pub fn asset(&self) -> AssetId {
        self.amount.asset_id()
    }
}
