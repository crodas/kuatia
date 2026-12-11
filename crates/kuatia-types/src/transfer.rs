//! The intent-based [`Transfer`] API: [`Movement`], [`TransferBuilder`], and
//! the [`Receipt`] returned on commit.

use crate::account_code::ParseAccountIdError;
use crate::amount::{Amount, AmountError};
use crate::envelope::Metadata;
use crate::ids::{AccountId, BookId, TransferId};
use crate::value_date::ValueDate;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::error::Error;
use std::fmt;

/// Confirmation of a committed transfer, with its content-addressed id.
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
    /// The account (subaccount) to debit.
    pub from: AccountId,
    /// The account (subaccount) to credit.
    pub to: AccountId,
    /// What moves. Negative for the offset leg of a deposit, where value enters
    /// the ledger instead of a move inside it.
    pub amount: Amount,
}

/// A transfer intent: one or more movements to execute atomically.
///
/// `resolve` turns the movements into the concrete postings of an
/// [`Envelope`](crate::Envelope) at commit time. A caller states *what* to do,
/// and not *which postings* to consume.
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

/// The metadata key for the reference a caller gives a transfer. Reserved, so a
/// reference set through [`TransferBuilder::reference`] and one written
/// straight into [`Transfer::metadata`] are the same field.
pub const REFERENCE_KEY: &str = "reference";

/// An argument a builder verb could not convert. One type, because a verb
/// takes an account and an amount, and either one can arrive in a form that
/// does not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferError {
    /// The amount could not be built, or two assets were combined.
    Amount(AmountError),
    /// The account code did not parse.
    AccountCode(ParseAccountIdError),
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Amount(e) => write!(f, "{e}"),
            Self::AccountCode(e) => write!(f, "{e}"),
        }
    }
}

impl Error for TransferError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Amount(e) => Some(e),
            Self::AccountCode(e) => Some(e),
        }
    }
}

impl From<AmountError> for TransferError {
    fn from(e: AmountError) -> Self {
        Self::Amount(e)
    }
}

impl From<ParseAccountIdError> for TransferError {
    fn from(e: ParseAccountIdError) -> Self {
        Self::AccountCode(e)
    }
}

/// Lets an infallible conversion satisfy a bound that accepts a fallible one,
/// so a bare id and an account code reach the same builder verb.
impl From<Infallible> for TransferError {
    fn from(never: Infallible) -> Self {
        match never {}
    }
}

/// The builder that assembles a [`Transfer`].
///
/// Every verb takes what the caller holds. An account arrives as an
/// [`AccountId`], a reference to one, an [`Account`](crate::Account) row, a
/// base id, an `(id, sub)` pair or an account code. An amount arrives as
/// anything that converts into an [`Amount`]: `(500, usd)` for minor units,
/// `("5.00", usd)` for the written form, and `(usd, cent)` for a value already
/// in hand. A conversion that fails is held until [`build`](Self::build). So
/// the chain stays fluent, and one bad argument cannot be mistaken for a
/// committed transfer.
#[derive(Default)]
pub struct TransferBuilder {
    transfer: Transfer,
    /// First conversion failure, surfaced by `build`. First rather than last,
    /// because that is the one the caller wrote before the others.
    error: Option<TransferError>,
}

impl TransferBuilder {
    /// Create an empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a movement. The neutral form, for a leg that is not a payment, such
    /// as each side of an exchange.
    pub fn movement<A>(
        mut self,
        from: impl TryInto<AccountId, Error: Into<TransferError>>,
        to: impl TryInto<AccountId, Error: Into<TransferError>>,
        amount: A,
    ) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<TransferError>,
    {
        let from = match from.try_into() {
            Ok(from) => from,
            Err(e) => {
                self.remember(e.into());
                return self;
            }
        };
        let to = match to.try_into() {
            Ok(to) => to,
            Err(e) => {
                self.remember(e.into());
                return self;
            }
        };
        match amount.try_into() {
            Ok(amount) => self.transfer.movements.push(Movement { from, to, amount }),
            Err(e) => self.remember(e.into()),
        }
        self
    }

    /// Add a payment. Both endpoints carry their own subaccount, so this spans
    /// subaccounts as readily as main accounts.
    pub fn pay<A>(
        self,
        from: impl TryInto<AccountId, Error: Into<TransferError>>,
        to: impl TryInto<AccountId, Error: Into<TransferError>>,
        amount: A,
    ) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<TransferError>,
    {
        self.movement(from, to, amount)
    }

    /// Add a deposit. It creates an offset posting on the external account and
    /// credits the target account. It pushes two movements whose net debit on
    /// the external account is zero.
    pub fn deposit<A>(
        mut self,
        to: impl TryInto<AccountId, Error: Into<TransferError>>,
        amount: A,
        external: impl TryInto<AccountId, Error: Into<TransferError>>,
    ) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<TransferError>,
    {
        let external = match external.try_into() {
            Ok(external) => external,
            Err(e) => {
                self.remember(e.into());
                return self;
            }
        };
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
                self.remember(e.into());
                return self;
            }
        };
        self.movement(external, external, offset)
            .movement(external, to, amount)
    }

    /// Add a withdrawal, which moves value from an account to an external
    /// destination.
    pub fn withdraw<A>(
        self,
        from: impl TryInto<AccountId, Error: Into<TransferError>>,
        amount: A,
        external: impl TryInto<AccountId, Error: Into<TransferError>>,
    ) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<TransferError>,
    {
        self.movement(from, external, amount)
    }

    fn remember(&mut self, error: TransferError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }

    /// Set the book.
    pub fn book(mut self, book: BookId) -> Self {
        self.transfer.book = book;
        self
    }

    /// Attach the own reference of the caller to this transfer. It is a payment
    /// reference, an order id, or whatever names the event in the system that
    /// asks for it.
    ///
    /// Give every distinct transfer a distinct reference. The id of a transfer
    /// is the hash of its content. So two byte-identical transfers *are* one
    /// transfer, and the second commit is reported as an already-committed
    /// replay rather than applied.
    ///
    /// A payment tells itself apart, because the postings it consumes differ
    /// from the ones the payment before it consumed. A transfer that consumes
    /// nothing cannot. Two deposits of the same amount to the same account are
    /// identical, and with no reference the second one is discarded.
    ///
    /// Retry safety is the same mechanism the other way round. Repeat the
    /// reference to make a retry idempotent, and a redelivered request
    /// collapses onto the transfer it already committed.
    ///
    /// Set this before [`metadata`](Self::metadata), which replaces the whole
    /// map.
    pub fn reference(mut self, reference: impl Into<String>) -> Self {
        self.transfer
            .metadata
            .insert(REFERENCE_KEY.to_string(), reference.into().into_bytes());
        self
    }

    /// Set the day this entry takes effect. Use it for an entry booked on a
    /// different day than it belongs to. A backdated correction, a future-dated
    /// standing order and a late trade are all such entries.
    ///
    /// The value date is part of the content address of the transfer, so two
    /// otherwise identical entries valued on different days are two transfers.
    /// So nothing can correct a value date in place. An entry with the wrong
    /// value is reversed and reposted, which is the trail an auditor expects
    /// anyway.
    ///
    /// This does not change when the transfer commits. The commit instant stays
    /// the ledger's own clock, because that is what balance reads are ordered
    /// by.
    pub fn value_date(mut self, value_date: ValueDate) -> Self {
        self.transfer.value_date = Some(value_date);
        self
    }

    /// Set the free-form metadata. It replaces the whole map, and that covers
    /// any [`reference`](Self::reference) already set.
    pub fn metadata(mut self, metadata: Metadata) -> Self {
        self.transfer.metadata = metadata;
        self
    }

    /// Consume the builder and return the [`Transfer`], or the first argument
    /// that could not be converted.
    pub fn build(self) -> Result<Transfer, TransferError> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.transfer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Account;
    use crate::asset::Asset;
    use crate::ids::AssetId;
    use std::sync::Arc;

    fn usd() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
    }

    #[test]
    fn every_form_that_names_an_account_reaches_a_verb() {
        let usd = usd();
        let alice = AccountId::new(1);
        let row = Account::new(2);
        let transfer = TransferBuilder::new()
            .pay(1, 2, ("1.00", &usd))
            .pay(alice, &row, ("1.00", &usd))
            .pay(&alice, row.clone(), ("1.00", &usd))
            .pay((1, 5), alice.to_string(), ("1.00", &usd))
            .pay(alice.to_grouped(), (2, 7), ("1.00", &usd))
            .build()
            .expect("every form converts");
        assert_eq!(transfer.movements.len(), 5);
        assert_eq!(transfer.movements[0].from, alice);
        assert_eq!(transfer.movements[1].to, row.id);
        assert_eq!(transfer.movements[3].from, AccountId::with_sub(1, 5));
        assert_eq!(transfer.movements[3].to, alice);
        assert_eq!(transfer.movements[4].from, alice);
    }

    #[test]
    fn an_account_code_that_does_not_parse_surfaces_at_build() {
        let usd = usd();
        let error = TransferBuilder::new()
            .pay("not-an-account-code", 2, ("1.00", &usd))
            .build()
            .expect_err("a bad code must not build");
        assert_eq!(error, TransferError::AccountCode(ParseAccountIdError));
    }

    #[test]
    fn the_first_failure_wins_whichever_argument_it_came_from() {
        let usd = usd();
        let error = TransferBuilder::new()
            .pay(1, 2, ("not-an-amount", &usd))
            .pay("not-an-account-code", 2, ("1.00", &usd))
            .build()
            .expect_err("a bad amount must not build");
        assert!(matches!(error, TransferError::Amount(_)));
    }

    #[test]
    fn a_deposit_names_its_external_account_in_any_form() {
        let usd = usd();
        let external = AccountId::new(99);
        let transfer = TransferBuilder::new()
            .deposit(1, ("100.00", &usd), external.to_string())
            .build()
            .expect("a code names the external account");
        assert_eq!(transfer.movements.len(), 2);
        assert_eq!(transfer.movements[0].from, external);
        assert_eq!(transfer.movements[0].to, external);
        assert_eq!(transfer.movements[1].from, external);
    }
}
