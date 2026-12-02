//! The intent-based [`Transfer`] API: [`Movement`], [`TransferBuilder`], and
//! the [`Receipt`] returned on commit.

use crate::amount::{Amount, AmountError};
use crate::envelope::Metadata;
use crate::ids::{AccountId, BookId, TransferId};
use crate::value_date::ValueDate;
use serde::{Deserialize, Serialize};

/// Confirmation of a committed transfer, carrying its content-addressed id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    /// Content-addressed id of the committed transfer.
    pub transfer_id: TransferId,
}

/// A single movement within a transfer: move value from one account to another.
///
/// Every operation (pay, deposit, withdraw) is expressed as one or more
/// movements.  The resolve step aggregates net debits per account and selects
/// postings only for accounts with a positive net debit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    /// Account (subaccount) being debited.
    pub from: AccountId,
    /// Account (subaccount) being credited.
    pub to: AccountId,
    /// What moves. Negative for the offset leg of a deposit, where value
    /// enters the ledger rather than moving inside it.
    pub amount: Amount,
}

/// A transfer intent: one or more movements to execute atomically.
///
/// `resolve` turns the movements into the concrete postings of an
/// [`Envelope`](crate::Envelope) at commit time. Callers express *what* should
/// happen, not *which postings* to consume.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    /// Movements to execute atomically.
    pub movements: Vec<Movement>,
    /// Book this entity belongs to.
    pub book: BookId,
    /// Day this entry takes effect, when that differs from the day it is
    /// committed. `None` means the two are the same.
    pub value_date: Option<ValueDate>,
    /// Free-form key-value metadata.
    pub metadata: Metadata,
}

/// Metadata key holding a transfer's caller-supplied reference. Reserved, so a
/// reference set through [`TransferBuilder::reference`] and one written straight
/// into [`Transfer::metadata`] are the same field.
pub const REFERENCE_KEY: &str = "reference";

/// Builder for constructing [`Transfer`] values.
///
/// Every verb takes one amount rather than an asset beside a number, and takes
/// anything that converts into an [`Amount`]: `(500, usd)` for minor units,
/// `("5.00", usd)` for the written form, `(usd, cent)` for a value already in
/// hand. A conversion that fails is held until [`build`](Self::build), so the
/// chain stays fluent and one bad amount cannot be mistaken for a committed
/// transfer.
#[derive(Default)]
pub struct TransferBuilder {
    transfer: Transfer,
    /// First conversion failure, surfaced by `build`. First rather than last,
    /// because that is the one the caller wrote before the others.
    error: Option<AmountError>,
}

impl TransferBuilder {
    /// Create an empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a movement. The neutral spelling, for a leg that is not a payment:
    /// each side of an exchange, for instance.
    pub fn movement<A>(mut self, from: AccountId, to: AccountId, amount: A) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<AmountError>,
    {
        match amount.try_into() {
            Ok(amount) => self.transfer.movements.push(Movement { from, to, amount }),
            Err(e) => self.remember(e.into()),
        }
        self
    }

    /// Add a payment. Both endpoints carry their own subaccount, so this spans
    /// subaccounts as readily as main accounts.
    pub fn pay<A>(self, from: AccountId, to: AccountId, amount: A) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<AmountError>,
    {
        self.movement(from, to, amount)
    }

    /// Add a deposit: creates an offset posting on the external account and
    /// credits the target account. Pushes two movements whose net debit on the
    /// external account is zero.
    pub fn deposit<A>(mut self, to: AccountId, amount: A, external: AccountId) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<AmountError>,
    {
        let amount = match amount.try_into() {
            Ok(amount) => amount,
            Err(e) => {
                self.remember(e.into());
                return self;
            }
        };
        let offset = match amount.checked_neg() {
            Ok(offset) => offset,
            Err(e) => {
                self.remember(e);
                return self;
            }
        };
        self.movement(external, external, offset)
            .movement(external, to, amount)
    }

    /// Add a withdrawal: move value from an account to an external destination.
    pub fn withdraw<A>(self, from: AccountId, amount: A, external: AccountId) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<AmountError>,
    {
        self.movement(from, external, amount)
    }

    fn remember(&mut self, error: AmountError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }

    /// Set the book.
    pub fn book(mut self, book: BookId) -> Self {
        self.transfer.book = book;
        self
    }

    /// Attach the caller's own reference for this transfer: a payment reference,
    /// an order id, whatever identifies the event in the system asking for it.
    ///
    /// Give every distinct transfer a distinct reference. A transfer's id is the
    /// hash of its content, so two transfers that are byte-identical *are* one
    /// transfer, and the second commit is reported as an already-committed
    /// replay rather than applied. A payment distinguishes itself, because the
    /// postings it consumes differ from the previous payment's. A transfer that
    /// consumes nothing cannot: two deposits of the same amount to the same
    /// account are identical, and without a reference the second is discarded.
    ///
    /// Retry safety is the same mechanism read the other way: repeat the
    /// reference to make a retry idempotent, and a redelivered request collapses
    /// onto the transfer it already committed.
    ///
    /// Set this before [`metadata`](Self::metadata), which replaces the whole
    /// map.
    pub fn reference(mut self, reference: impl Into<String>) -> Self {
        self.transfer
            .metadata
            .insert(REFERENCE_KEY.to_string(), reference.into().into_bytes());
        self
    }

    /// Set the day this entry takes effect, for an entry booked on a different
    /// day than it belongs to: a backdated correction, a future-dated standing
    /// order, a trade settling later.
    ///
    /// The value date is part of the transfer's content address, so two
    /// otherwise identical entries valued on different days are two transfers.
    /// It follows that a value date cannot be corrected in place: an entry
    /// valued wrongly is reversed and reposted, which is the trail an auditor
    /// expects anyway.
    ///
    /// This does not change when the transfer commits. The commit instant stays
    /// the ledger's own clock, because that is what balance reads are ordered
    /// by.
    pub fn value_date(mut self, value_date: ValueDate) -> Self {
        self.transfer.value_date = Some(value_date);
        self
    }

    /// Set the free-form metadata, replacing the whole map including any
    /// [`reference`](Self::reference) already set.
    pub fn metadata(mut self, metadata: Metadata) -> Self {
        self.transfer.metadata = metadata;
        self
    }

    /// Consume the builder and return the [`Transfer`], or the first amount
    /// that could not be converted.
    pub fn build(self) -> Result<Transfer, AmountError> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.transfer),
        }
    }
}
