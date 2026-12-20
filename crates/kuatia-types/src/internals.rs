//! The seam the rest of this workspace uses to reach an amount's integer.
//!
//! Not part of the public API. [`Cent`] is deliberately absent from every
//! public signature. The storage backends still have to bind an integer to a
//! column, and the ledger has to do checked arithmetic. They are separate
//! crates, so `pub(crate)` cannot serve them.
//!
//! These four functions are that route, kept in one place so it stays
//! greppable. The money vocabulary is re-exported here for the same reason: a
//! caller of the ledger names amounts and assets, and never the integer behind
//! them.
//!
//! There are four and not two because an amount carries a direction, so a
//! caller must say which integer it wants. A sum of legs wants the directed
//! value and a turnover column wants the magnitude, and both are a [`Cent`], so
//! only the name tells them apart.

use std::sync::Arc;

use crate::amount::{Amount, Direction};
use crate::asset::Asset;
pub use kuatia_money::{
    Cent, OverflowError, ParseDecimalError, Scale, decode_storage_i128, encode_storage_i128,
};

/// The directed value in minor units: negative for a debit. This is what a sum
/// of legs folds.
pub fn signed(amount: &Amount) -> Cent {
    amount.cent()
}

/// The magnitude in minor units, which is never negative. This is what a money
/// column keeps, beside the direction column that names its side.
pub fn magnitude(amount: &Amount) -> Cent {
    amount.magnitude_cent()
}

/// An amount of `asset` from a directed value, so the sign decides the
/// direction. The route an exact sum takes back into an amount, and the one
/// place in the workspace that reads a sign.
pub fn from_signed(asset: Arc<Asset>, value: Cent) -> Amount {
    Amount::from_signed(asset, value)
}

/// An amount of `asset` from a magnitude and the direction it points. The
/// magnitude is taken as written, so a negative one is read as its own
/// magnitude pointing `direction`.
pub fn directed(asset: Arc<Asset>, direction: Direction, magnitude: Cent) -> Amount {
    Amount::directed(asset, direction, magnitude)
}
