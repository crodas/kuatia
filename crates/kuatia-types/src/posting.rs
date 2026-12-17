//! Posting records, the side they land on, and their derived lifecycle state.

use std::error::Error;
use std::fmt;

use crate::amount::{Amount, AmountError};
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

/// Which side of the book an entry lands on.
///
/// A caller names the side and the ledger derives the sign from it, so
/// arithmetic can produce a wrong magnitude but never an inverted entry.
///
/// `Side` names one leg. It is not the normal side of an account, which is
/// [`AccountFlags::CREDIT_NORMAL`](crate::AccountFlags::CREDIT_NORMAL) and
/// enforces nothing: a credit-normal account still takes debit legs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    /// Value leaving the account. It signs its magnitude negative.
    Debit,
    /// Value arriving at the account. It signs its magnitude positive.
    Credit,
}

impl Side {
    /// The opposite side, which is what a reversal and a counter-entry take.
    pub fn flip(self) -> Self {
        match self {
            Self::Debit => Self::Credit,
            Self::Credit => Self::Debit,
        }
    }

    /// True for [`Side::Debit`].
    pub fn is_debit(self) -> bool {
        matches!(self, Self::Debit)
    }

    /// True for [`Side::Credit`].
    pub fn is_credit(self) -> bool {
        matches!(self, Self::Credit)
    }

    /// `magnitude` with this side applied: negative for a debit, positive for
    /// a credit. The inverse of [`Side::split`].
    ///
    /// Total, because a magnitude is never negative and so never reaches the
    /// saturation point of the negation.
    pub fn applied_to(self, magnitude: &Amount) -> Amount {
        match self {
            Self::Credit => magnitude.clone(),
            Self::Debit => magnitude.negated_magnitude(),
        }
    }

    /// Split a signed amount into the side it lands on and its magnitude. The
    /// inverse of [`Posting::signed`], and the route a stored row takes back
    /// into a posting, because an amount column keeps the signed value.
    ///
    /// Zero has no sign, so it comes back as a credit of nothing. The one
    /// commit path never writes a posting of zero. A movement amount must be
    /// positive, change is created only when it is positive, and a compaction
    /// of net zero creates no posting at all.
    pub fn split(amount: &Amount) -> Result<(Self, Amount), PostingError> {
        if amount.is_negative() {
            let magnitude = amount.checked_neg().map_err(PostingError::Amount)?;
            return Ok((Self::Debit, magnitude));
        }
        Ok((Self::Credit, amount.clone()))
    }
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Debit => write!(f, "debit"),
            Self::Credit => write!(f, "credit"),
        }
    }
}

/// Why a posting could not be built from a side and a magnitude.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PostingError {
    /// The magnitude is below zero. A side already says which way the entry
    /// goes, so a negative magnitude would state the direction twice and the
    /// two statements could disagree.
    NegativeMagnitude(Amount),
    /// The magnitude of a stored signed value does not fit the money backing.
    /// Only a value at the minimum of a wider backing reaches this.
    Amount(AmountError),
}

impl fmt::Display for PostingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NegativeMagnitude(a) => {
                write!(f, "a posting magnitude must not be negative, got {a}")
            }
            Self::Amount(e) => write!(f, "posting magnitude: {e}"),
        }
    }
}

impl Error for PostingError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NegativeMagnitude(_) => None,
            Self::Amount(e) => Some(e),
        }
    }
}

/// A quantity of one asset on one side of the book, owned by exactly one
/// account.
///
/// The `side` is what says which way the entry goes, and the `amount` is a
/// magnitude that is never negative. A debit is value leaving the account: an
/// amount it owes, an issuance, an external flow, or an overdraft. A debit leg
/// is allowed on any account except one that forbids overdraft, which carries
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
    /// Which way the entry goes. The stored sign comes from here.
    pub side: Side,
    /// How much, with the asset it is denominated in. A magnitude, so never
    /// negative.
    pub amount: Amount,
}

impl Posting {
    /// Construct a posting record on one side of the book.
    ///
    /// # Errors
    ///
    /// Refuses a negative magnitude: the side already carries the direction.
    pub fn new(
        id: PostingId,
        owner: impl Into<AccountId>,
        side: Side,
        amount: Amount,
    ) -> Result<Self, PostingError> {
        if amount.is_negative() {
            return Err(PostingError::NegativeMagnitude(amount));
        }
        Ok(Self {
            id,
            owner: owner.into(),
            side,
            amount,
        })
    }

    /// Rebuild a posting from the signed value a storage column keeps, through
    /// [`Side::split`].
    pub fn from_signed(
        id: PostingId,
        owner: impl Into<AccountId>,
        signed: &Amount,
    ) -> Result<Self, PostingError> {
        let (side, amount) = Side::split(signed)?;
        Ok(Self {
            id,
            owner: owner.into(),
            side,
            amount,
        })
    }

    /// The magnitude with its side applied: negative for a debit, positive for
    /// a credit. This is what conservation folds, what a storage column keeps,
    /// and what the content address hashes.
    pub fn signed(&self) -> Amount {
        self.side.applied_to(&self.amount)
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
    /// Which way the entry goes. The stored sign comes from here.
    pub side: Side,
    /// How much, as a magnitude that is never negative. Validation refuses an
    /// envelope that carries a negative one.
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
    /// A posting to create on `side`, with no payer recorded.
    pub fn new(owner: impl Into<AccountId>, side: Side, amount: Amount) -> Self {
        Self {
            owner: owner.into(),
            side,
            amount,
            payer: None,
        }
    }

    /// The same, with the account the value came from.
    pub fn paid_by(mut self, payer: impl Into<AccountId>) -> Self {
        self.payer = Some(payer.into());
        self
    }

    /// The magnitude with its side applied, as on [`Posting::signed`].
    pub fn signed(&self) -> Amount {
        self.side.applied_to(&self.amount)
    }

    /// The asset this posting denominates, which is what storage and the
    /// content address carry.
    pub fn asset(&self) -> AssetId {
        self.amount.asset_id()
    }
}
