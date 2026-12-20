//! Domain types for the ledger.
//!
//! These types model the UTXO-style ledger, where value is held as
//! **postings**. A posting is an amount on one side of the book that exactly
//! one account owns.
//! The balance of an account is the sum of its active postings. So the ledger
//! needs no mutable balance field, and a replay of the transfer log audits it.

pub mod autoid;

mod account;
mod account_code;
mod amount;
mod asset;
mod book;
mod canonical;
mod envelope;
mod ids;
pub mod internals;
mod posting;
mod transfer;
mod value_date;

pub use account_code::{
    DEFAULT_ID_SEED, ID_BITS, ParseAccountIdError, SUB_BITS, id_seed, set_id_seed,
};

// The content-addressing contract (trait, version byte, write helpers, and
// every `impl ToBytes`) lives in `canonical`. Re-exported here so the public
// surface stays `kuatia_types::{ToBytes, CANONICAL_VERSION, write_*}`.
pub use canonical::{
    CANONICAL_VERSION, ToBytes, write_i64, write_u16, write_u32, write_u64, write_u128,
};

pub use kuatia_money::OverflowError;

pub use account::{Account, AccountFlags};
pub use amount::{Amount, AmountError, Denominate, Direction};
pub use asset::Asset;
pub use book::{Book, BookBuilder, BookPolicy};
pub use envelope::{COMPACTION_KEY, Envelope, EnvelopeBuilder, Metadata, REVERSAL_KEY};
pub use ids::{AccountId, AccountSnapshotId, AssetId, BookId, DEFAULT_BOOK, PostingId, TransferId};
pub use posting::{NewPosting, Posting, PostingFilter, PostingState};
pub use transfer::{Movement, REFERENCE_KEY, Receipt, Transfer, TransferBuilder, TransferError};
pub use value_date::{InvalidDate, ValueDate};
