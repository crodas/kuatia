//! Posting records and their derived lifecycle state. The direction a leg
//! goes is on its [`Amount`], so nothing here restates it.

use crate::amount::{Amount, Direction};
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

/// A quantity of one asset on one side of the book, owned by exactly one
/// account.
///
/// The amount carries which way the entry goes, so a leg states its direction
/// one time. A debit is value leaving the account: an amount it owes, an
/// issuance, an external flow, or an overdraft. A debit leg is allowed on any
/// account except one that forbids overdraft, which carries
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
    /// How much, which way, and in which asset.
    pub amount: Amount,
}

impl Posting {
    /// Construct a posting record. Infallible: the amount already carries its
    /// direction and its magnitude is never negative.
    pub fn new(id: PostingId, owner: impl Into<AccountId>, amount: Amount) -> Self {
        Self {
            id,
            owner: owner.into(),
            amount,
        }
    }

    /// Which way this leg goes.
    pub fn direction(&self) -> Direction {
        self.amount.direction()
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
    /// How much, which way, and in which asset.
    pub amount: Amount,
    /// Provenance: who funded this posting. Descriptive only. The
    /// content-address preimage leaves it out (see the `ToBytes` of
    /// [`NewPosting`]), so it affects neither the
    /// [`TransferId`](crate::TransferId) nor the idempotency key. It is
    /// persisted on the envelope record for an audit, and not on the stored
    /// [`Posting`].
    ///
    /// The owner's own id here means change: the account is taking back the
    /// part of its own leg that the net did not need, so no value came from
    /// anywhere. A turnover read needs that apart from a leg the account
    /// issued, which carries no payer and looks identical otherwise.
    pub payer: Option<AccountId>,
}

impl NewPosting {
    /// A posting to create, with no payer recorded.
    pub fn new(owner: impl Into<AccountId>, amount: Amount) -> Self {
        Self {
            owner: owner.into(),
            amount,
            payer: None,
        }
    }

    /// The same, with the account the value came from. Naming the owner marks
    /// the posting as change rather than value received.
    pub fn paid_by(mut self, payer: impl Into<AccountId>) -> Self {
        self.payer = Some(payer.into());
        self
    }

    /// Which way this leg goes.
    pub fn direction(&self) -> Direction {
        self.amount.direction()
    }

    /// The asset this posting denominates, which is what storage and the
    /// content address carry.
    pub fn asset(&self) -> AssetId {
        self.amount.asset_id()
    }
}
