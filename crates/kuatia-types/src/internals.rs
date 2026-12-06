//! The seam the rest of this workspace uses to reach an amount's integer.
//!
//! Not part of the public API. [`Cent`] is deliberately absent from every
//! public signature. The storage backends still have to bind an integer to a
//! column, and the ledger has to do checked arithmetic. They are separate
//! crates, so `pub(crate)` cannot serve them.
//!
//! These two functions are that route, kept in one place so it stays greppable.
//! The money vocabulary is re-exported here for the same reason: a caller of
//! the ledger names amounts and assets, and never the integer behind them.

use std::sync::Arc;

use crate::amount::Amount;
use crate::asset::Asset;
pub use kuatia_money::{
    Cent, OverflowError, ParseDecimalError, Scale, decode_storage_i128, encode_storage_i128,
};

/// The value of the amount in minor units.
pub fn cent(amount: &Amount) -> Cent {
    amount.cent()
}

/// An amount of `asset` from a value already in minor units.
pub fn amount(asset: Arc<Asset>, value: Cent) -> Amount {
    Amount::from((value, asset))
}
