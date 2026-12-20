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

/// One line of a transfer: value moves out of one account and into another.
///
/// The resolve step aggregates the net debit for each (account, asset) pair, and
/// it selects postings for a pair that owes value and forbids overdraft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    /// The account (subaccount) to debit.
    pub from: AccountId,
    /// The account (subaccount) to credit.
    pub to: AccountId,
    /// What moves. Always positive: the sign of a posting comes from the side
    /// it lands on, and not from the intent a caller wrote.
    pub amount: Amount,
}

/// A transfer intent: one or more movements to execute atomically. It is one
/// journal entry, and a compound entry is one that holds more than one
/// movement.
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
    /// Instant this entry was committed, in unix milliseconds, for an entry
    /// imported from the ledger that already recorded it. `None` takes the
    /// clock, which is what every native commit does.
    ///
    /// It is the real commit instant and never a chosen one: the ledger
    /// refuses a value that falls at or below a balance cache point that
    /// already exists, because such a row would never be folded (ADR-0030).
    /// This is not [`value_date`](Self::value_date), which is the business day
    /// an entry takes effect and bounds no read of the cache.
    #[serde(default)]
    pub created_at: Option<i64>,
    /// Free-form key-value metadata.
    pub metadata: Metadata,
}

/// The metadata key for the reference a caller gives a transfer. Reserved, so a
/// reference set through [`TransferBuilder::reference`] and one written
/// straight into [`Transfer::metadata`] are the same field.
pub const REFERENCE_KEY: &str = "reference";

/// An argument the builder could not accept. One type, because the verb takes
/// an account and an amount, and either one can arrive in a form it refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferError {
    /// The amount could not be built, or two assets were combined.
    Amount(AmountError),
    /// The account code did not parse.
    AccountCode(ParseAccountIdError),
    /// The amount was zero or negative. Caught here because the same value
    /// reaches commit as a conservation failure, which names the wrong cause.
    NonPositiveAmount(Amount),
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Amount(e) => write!(f, "{e}"),
            Self::AccountCode(e) => write!(f, "{e}"),
            Self::NonPositiveAmount(a) => write!(f, "amount must be positive, got {a}"),
        }
    }
}

impl Error for TransferError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Amount(e) => Some(e),
            Self::AccountCode(e) => Some(e),
            Self::NonPositiveAmount(_) => None,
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
/// The verb takes what the caller holds. An account arrives as an
/// [`AccountId`], a reference to one, an [`Account`](crate::Account) row, a
/// base id, an `(id, sub)` pair or an account code. An amount arrives as
/// anything that converts into an [`Amount`]. That is `(500, usd)` for minor
/// units, `("5.00", usd)` for the written form, and `(usd, cent)` for a value
/// already in hand. A conversion that fails is held until
/// [`build`](Self::build). So the chain stays fluent, and one bad argument
/// cannot be mistaken for a committed transfer.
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

    /// Add one transfer: move `amount` out of `debit` and into `credit`.
    ///
    /// This is the only verb. A payment, a deposit and a withdrawal are the
    /// same call. The balance constraint of the account on the debit side is
    /// what makes them differ. A debit account that permits overdraft mints
    /// the negative counterpart of the amount, so value enters the ledger at
    /// that account. One that forbids overdraft must cover the amount from its
    /// own live postings.
    ///
    /// The amount must be positive. The debit side carries the sign, so a
    /// caller never writes one.
    pub fn transfer<A>(
        mut self,
        debit: impl TryInto<AccountId, Error: Into<TransferError>>,
        credit: impl TryInto<AccountId, Error: Into<TransferError>>,
        amount: A,
    ) -> Self
    where
        A: TryInto<Amount>,
        A::Error: Into<TransferError>,
    {
        let from = match debit.try_into() {
            Ok(from) => from,
            Err(e) => {
                self.remember(e.into());
                return self;
            }
        };
        let to = match credit.try_into() {
            Ok(to) => to,
            Err(e) => {
                self.remember(e.into());
                return self;
            }
        };
        match amount.try_into() {
            Ok(amount) if amount.direction().is_credit() && !amount.is_zero() => {
                self.transfer.movements.push(Movement { from, to, amount })
            }
            Ok(amount) => self.remember(TransferError::NonPositiveAmount(amount)),
            Err(e) => self.remember(e.into()),
        }
        self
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
    /// This does not change when the transfer commits. The commit instant is
    /// the ledger's own clock unless [`created_at`](Self::created_at) supplies
    /// one, and it is what balance reads are ordered by.
    pub fn value_date(mut self, value_date: ValueDate) -> Self {
        self.transfer.value_date = Some(value_date);
        self
    }

    /// Record the instant this entry was already committed, in unix
    /// milliseconds, for an import from the ledger that holds it. Omit it for
    /// every native commit, which then takes the clock.
    ///
    /// The content address does not cover the commit instant, so an entry
    /// imported with its original movements, value date and metadata keeps the
    /// [`TransferId`] it had.
    ///
    /// The ledger refuses a value that falls at or below a balance cache point
    /// an involved account already holds, because such a row would sit behind
    /// a watermark and no balance read would ever fold it (ADR-0030). So an
    /// import runs before the reads that build those points, or into a fresh
    /// ledger.
    pub fn created_at(mut self, created_at: i64) -> Self {
        self.transfer.created_at = Some(created_at);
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
    fn every_form_that_names_an_account_reaches_the_verb() {
        let usd = usd();
        let alice = AccountId::new(1);
        let row = Account::new(2);
        let transfer = TransferBuilder::new()
            .transfer(1, 2, ("1.00", &usd))
            .transfer(alice, &row, ("1.00", &usd))
            .transfer(&alice, row.clone(), ("1.00", &usd))
            .transfer((1, 5), alice.to_string(), ("1.00", &usd))
            .transfer(alice.to_grouped(), (2, 7), ("1.00", &usd))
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
            .transfer("not-an-account-code", 2, ("1.00", &usd))
            .build()
            .expect_err("a bad code must not build");
        assert_eq!(error, TransferError::AccountCode(ParseAccountIdError));
    }

    #[test]
    fn the_first_failure_wins_whichever_argument_it_came_from() {
        let usd = usd();
        let error = TransferBuilder::new()
            .transfer(1, 2, ("not-an-amount", &usd))
            .transfer("not-an-account-code", 2, ("1.00", &usd))
            .build()
            .expect_err("a bad amount must not build");
        assert!(matches!(error, TransferError::Amount(_)));
    }

    /// A movement of nothing names no transfer, and a negative value is not an
    /// amount at all, so the two are refused at different points: one by this
    /// builder and one by the conversion that never reaches it.
    #[test]
    fn an_amount_that_is_not_positive_is_refused() {
        let usd = usd();
        let zero = TransferBuilder::new()
            .transfer(1, 2, ("0.00", &usd))
            .build()
            .expect_err("only a positive amount names a transfer");
        assert!(matches!(zero, TransferError::NonPositiveAmount(_)));

        let negative = TransferBuilder::new()
            .transfer(1, 2, ("-1.00", &usd))
            .build()
            .expect_err("a negative value is not an amount");
        assert!(matches!(
            negative,
            TransferError::Amount(AmountError::NegativeMagnitude { .. })
        ));
    }

    /// A debit amount reaches the builder only when a caller hands one over
    /// already built, because no conversion makes one.
    #[test]
    fn a_debit_amount_names_no_movement() {
        let usd = usd();
        let error = TransferBuilder::new()
            .transfer(1, 2, Amount::try_from((100, &usd)).unwrap().into_debit())
            .build()
            .expect_err("a movement states its direction by its two accounts");
        assert!(matches!(error, TransferError::NonPositiveAmount(_)));
    }

    #[test]
    fn a_deposit_is_the_same_verb_with_the_boundary_on_the_debit_side() {
        let usd = usd();
        let external = AccountId::new(99);
        let transfer = TransferBuilder::new()
            .transfer(external.to_string(), 1, ("100.00", &usd))
            .build()
            .expect("a code names the boundary account");
        assert_eq!(transfer.movements.len(), 1);
        assert_eq!(transfer.movements[0].from, external);
        assert_eq!(transfer.movements[0].to, AccountId::new(1));
    }
}
