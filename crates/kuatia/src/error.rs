//! The error types of the async ledger layer.
//!
//! [`LedgerError`] unifies errors from the pure core (validation, selection)
//! and from storage, so callers get a single error type from every API.

use std::convert::Infallible;
use std::error::Error;
use std::fmt;

use kuatia_core::internals::OverflowError;
use kuatia_core::{
    AccountId, Amount, AmountError, AssetId, BatchOverlayError, BookId, InsufficientFunds,
    ParseAccountIdError, PostingError, PostingId, ResolveError, TransferError, TransferId,
    ValidationError,
};
use kuatia_storage::error::StoreError;

/// Unified error type for the async ledger API.
///
/// `Clone`, so a multi-transfer workflow can box the error that triggered its
/// unwind and still return the real variant to the caller. An
/// [`OverdraftExceeded`] found at commit stays an [`OverdraftExceeded`], and
/// does not become a stringified internal fault.
///
/// [`OverdraftExceeded`]: ValidationError::OverdraftExceeded
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum LedgerError {
    /// A transfer invariant was violated.
    Validation(ValidationError),
    /// A storage operation failed.
    Store(StoreError),
    /// Posting selection failed (e.g. insufficient funds).
    Selection(InsufficientFunds),
    /// The referenced transfer does not exist.
    TransferNotFound(TransferId),
    /// The posting cannot be reversed (e.g. already consumed).
    PostingNotReversible(PostingId),
    /// A consumed posting was no longer live at commit time: already spent,
    /// absent, or taken by a concurrent commit. The atomic commit refused it,
    /// and did not double-spend. Carries the first posting at fault.
    DoubleSpend(PostingId),
    /// The referenced account does not exist.
    AccountNotFound(AccountId),
    /// Cannot close an account that still has active postings.
    AccountNotEmpty(AccountId),
    /// The account is already closed.
    AccountAlreadyClosed(AccountId),
    /// An account with this id already exists.
    AccountAlreadyExists(AccountId),
    /// An account named both balance constraints. The floor forbids a negative
    /// posting as well as a negative balance, and the ceiling forbids a
    /// positive balance. So such an account could hold no posting of either
    /// sign, and it could take part in no transfer.
    ConflictingBalanceConstraints(AccountId),
    /// An account named the clearing rule beside a balance constraint. The
    /// clearing rule permits one balance where a constraint permits a range on
    /// one side. So the constraint could never reject anything, and a reader
    /// would still take it for a live rule.
    RedundantBalanceConstraint(AccountId),
    /// An account-version append did not land. The head was not at
    /// `expected - 1` when the append ran, because a concurrent transition
    /// moved it. Carries the version this call aimed at.
    AccountVersionConflict {
        /// Account whose version append was rejected.
        account: AccountId,
        /// Version this call aimed at (`current + 1` at read time).
        expected: u64,
    },
    /// An amount could not be built, or two assets were combined.
    Amount(AmountError),
    /// A posting could not be built from its side and its magnitude.
    Posting(PostingError),
    /// A transfer named an amount that is zero or negative. A movement states
    /// a magnitude and the side it lands on carries the direction, so a caller
    /// never writes a negative one.
    NonPositiveAmount(Amount),
    /// An account arrived as a code that does not parse. The checksum rejects a
    /// mistyped id here, so it never reaches the store.
    AccountCode(ParseAccountIdError),
    /// An amount named an asset that is not in the registry. An unregistered
    /// asset has no precision, so there is no amount of it to build.
    AssetNotFound(AssetId),
    /// An asset with this id is already registered. A row is immutable, so a
    /// second registration is rejected rather than merged.
    AssetAlreadyExists(AssetId),
    /// A code is registered with metadata other than the one asked for. The row
    /// is immutable and the stored precision is what every amount recorded
    /// against it was written at, so neither side can quietly win.
    AssetRedefined {
        /// The code both definitions claim.
        code: String,
        /// Decimal places the registry holds.
        registered: u8,
        /// Decimal places the caller asked for.
        requested: u8,
    },
    /// A transfer named a book that does not exist.
    BookNotFound(BookId),
    /// A book with this id already exists.
    BookAlreadyExists(BookId),
    /// The referenced inflight transaction does not exist (no authorize
    /// record).
    InflightNotFound(TransferId),
    /// The referenced transfer is not an inflight authorize, or its metadata is
    /// malformed.
    NotInflightTransaction(TransferId),
    /// The destination already has an open inflight hold; only one is allowed
    /// at a time per account.
    InflightAlreadyOpen(AccountId),
    /// The inflight transaction has no leg for this destination and asset.
    InflightLegNotFound {
        /// The destination account that has no leg.
        destination: AccountId,
        /// The asset that has no leg.
        asset: AssetId,
    },
    /// An inflight movement must move between two distinct accounts.
    InflightSelfMovement(AccountId),
    /// The metadata of a holding account cannot be replaced. It carries the leg
    /// table and the deadline the inflight layer reads back, so a replacement
    /// would move a deadline the ledger states cannot drift.
    InflightMetadataIsFixed(AccountId),
    /// A supplied commit time falls at or below a balance cache point that this
    /// account already holds. The row would sit behind the watermark, so no
    /// balance read would ever fold it and the two balance reads would disagree
    /// (ADR-0037).
    CommitTimeBehindWatermark {
        /// The account whose cache point the time falls behind.
        account: AccountId,
        /// The asset of that cache point.
        asset: AssetId,
        /// The commit time the caller supplied.
        supplied: i64,
        /// The watermark of the newest cache point, which the time must exceed.
        watermark: i64,
    },
    /// Monetary arithmetic overflow.
    Overflow,
    /// The loader under-fetched. A balance key `validate_and_plan` reads was
    /// not loaded. Validation would read an absent key as zero and could
    /// approve an overdraft, so this fails loudly instead. A bug at the load
    /// and validate seam, and not a user error. Carries the key that is absent.
    UnderFetchedState {
        /// Account whose balance was not loaded.
        account: AccountId,
        /// Asset whose balance was not loaded.
        asset: AssetId,
    },
    /// A batch carried no transfer. A batch is an atomic unit of work, and an
    /// empty one names none.
    EmptyBatch,
    /// A batch carried more transfers than one transaction can hold.
    BatchTooLarge {
        /// Transfers the caller passed.
        len: usize,
        /// The most one batch can carry.
        max: usize,
    },
    /// One transfer of a batch was refused, so the whole batch applied nothing.
    /// Carries its position and the error it would have produced on its own.
    BatchRejected {
        /// Position in the batch of the transfer at fault.
        index: usize,
        /// Why that transfer was refused.
        source: Box<LedgerError>,
    },
    /// Some transfers of a batch were already committed and some were not, so
    /// the batch names no single state to reach. An atomic batch cannot produce
    /// that state itself, so one of them was committed on its own. Nothing was
    /// applied.
    BatchPartialReplay {
        /// Positions of the transfers that are already committed.
        already: Vec<usize>,
    },
    /// A transfer in a multi-transfer workflow failed, and so did the reversal
    /// of an earlier one, so the ledger is left part-applied.
    CompensationFailed {
        /// The error that triggered compensation.
        original: Box<LedgerError>,
        /// The error that occurred during compensation.
        compensation: Box<LedgerError>,
    },
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(e) => write!(f, "validation: {e}"),
            Self::Store(e) => write!(f, "store: {e}"),
            Self::Selection(e) => write!(f, "selection: {e}"),
            Self::TransferNotFound(id) => write!(f, "transfer not found: {id:?}"),
            Self::PostingNotReversible(id) => write!(f, "posting not reversible: {id:?}"),
            Self::DoubleSpend(id) => write!(f, "posting already spent: {id:?}"),
            Self::AccountNotFound(id) => write!(f, "account not found: {id:?}"),
            Self::AccountNotEmpty(id) => write!(f, "account not empty: {id:?}"),
            Self::AccountAlreadyClosed(id) => write!(f, "account already closed: {id:?}"),
            Self::AccountAlreadyExists(id) => write!(f, "account already exists: {id:?}"),
            Self::ConflictingBalanceConstraints(id) => write!(
                f,
                "account {id:?} forbids both overdraft and surplus, so it could hold no posting"
            ),
            Self::RedundantBalanceConstraint(id) => write!(
                f,
                "account {id:?} names the clearing rule beside a balance constraint, so one of \
                 the two could never reject anything"
            ),
            Self::AccountVersionConflict { account, expected } => write!(
                f,
                "account version conflict for {account:?}: could not append version {expected}"
            ),
            Self::Amount(e) => write!(f, "amount: {e}"),
            Self::Posting(e) => write!(f, "posting: {e}"),
            Self::NonPositiveAmount(a) => write!(f, "amount must be positive, got {a}"),
            Self::AccountCode(e) => write!(f, "account: {e}"),
            Self::AssetNotFound(id) => write!(f, "asset not registered: {id:?}"),
            Self::AssetAlreadyExists(id) => write!(f, "asset already registered: {id:?}"),
            Self::AssetRedefined {
                code,
                registered,
                requested,
            } => write!(
                f,
                "asset {code} is registered with {registered} decimals, asked for {requested}"
            ),
            Self::BookNotFound(id) => write!(f, "book not found: {id:?}"),
            Self::BookAlreadyExists(id) => write!(f, "book already exists: {id:?}"),
            Self::InflightNotFound(id) => write!(f, "inflight transaction not found: {id:?}"),
            Self::NotInflightTransaction(id) => {
                write!(f, "not an inflight authorize transaction: {id:?}")
            }
            Self::InflightAlreadyOpen(id) => {
                write!(f, "account already has an open inflight hold: {id:?}")
            }
            Self::InflightLegNotFound { destination, asset } => write!(
                f,
                "inflight leg not found for destination {destination:?} asset {asset:?}"
            ),
            Self::InflightSelfMovement(id) => {
                write!(f, "inflight movement must have distinct from/to: {id:?}")
            }
            Self::InflightMetadataIsFixed(id) => {
                write!(f, "metadata of holding account {id:?} is create-only")
            }
            Self::CommitTimeBehindWatermark {
                account,
                asset,
                supplied,
                watermark,
            } => write!(
                f,
                "commit time {supplied} is at or below the cache watermark {watermark} \
                 of account {account:?} asset {asset:?}"
            ),
            Self::Overflow => write!(f, "monetary amount overflow"),
            Self::UnderFetchedState { account, asset } => write!(
                f,
                "loader under-fetched balance for account {account:?} asset {asset:?}"
            ),
            Self::EmptyBatch => write!(f, "batch carried no transfer"),
            Self::BatchTooLarge { len, max } => {
                write!(f, "batch of {len} transfers is over the limit of {max}")
            }
            Self::BatchRejected { index, source } => {
                write!(f, "transfer {index} of the batch was refused: {source}")
            }
            Self::BatchPartialReplay { already } => write!(
                f,
                "batch is already committed at positions {already:?} and new elsewhere"
            ),
            Self::CompensationFailed {
                original,
                compensation,
            } => write!(
                f,
                "compensation failed: original={original}, compensation={compensation}"
            ),
        }
    }
}

impl Error for LedgerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Validation(e) => Some(e),
            Self::Store(e) => Some(e),
            Self::Selection(e) => Some(e),
            Self::Amount(e) => Some(e),
            Self::Posting(e) => Some(e),
            Self::NonPositiveAmount(_) => None,
            Self::AccountCode(e) => Some(e),
            Self::Overflow => Some(&OverflowError),
            Self::BatchRejected { source, .. } => Some(source.as_ref()),
            Self::CompensationFailed { original, .. } => Some(original.as_ref()),
            _ => None,
        }
    }
}

impl From<PostingError> for LedgerError {
    fn from(e: PostingError) -> Self {
        LedgerError::Posting(e)
    }
}

impl From<ValidationError> for LedgerError {
    fn from(e: ValidationError) -> Self {
        LedgerError::Validation(e)
    }
}

impl From<BatchOverlayError> for LedgerError {
    fn from(e: BatchOverlayError) -> Self {
        match e {
            // The overlay was asked for a posting nobody supplied, which a
            // caller sees as a consumed posting that does not resolve.
            BatchOverlayError::ConsumedPostingMissing(id) => {
                LedgerError::Validation(ValidationError::PostingNotFound(id))
            }
            BatchOverlayError::Overflow => LedgerError::Overflow,
        }
    }
}

impl From<StoreError> for LedgerError {
    fn from(e: StoreError) -> Self {
        LedgerError::Store(e)
    }
}

impl From<ResolveError> for LedgerError {
    fn from(e: ResolveError) -> Self {
        match e {
            ResolveError::Selection(s) => LedgerError::Selection(s),
            ResolveError::Overflow => LedgerError::Overflow,
        }
    }
}

impl From<AmountError> for LedgerError {
    fn from(e: AmountError) -> Self {
        Self::Amount(e)
    }
}

impl From<OverflowError> for LedgerError {
    fn from(_: OverflowError) -> Self {
        LedgerError::Overflow
    }
}

impl From<ParseAccountIdError> for LedgerError {
    fn from(e: ParseAccountIdError) -> Self {
        Self::AccountCode(e)
    }
}

/// Flat and not nested. A caller matches an amount failure the same way,
/// whether it came from a builder verb or from an amount it built itself.
impl From<TransferError> for LedgerError {
    fn from(e: TransferError) -> Self {
        match e {
            TransferError::Amount(e) => Self::Amount(e),
            TransferError::AccountCode(e) => Self::AccountCode(e),
            TransferError::NonPositiveAmount(a) => Self::NonPositiveAmount(a),
        }
    }
}

/// Lets an account that needs no parse satisfy a bound that accepts one that
/// does. So a bare id and an account code reach the same method.
impl From<Infallible> for LedgerError {
    fn from(never: Infallible) -> Self {
        match never {}
    }
}
