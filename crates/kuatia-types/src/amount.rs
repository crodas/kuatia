//! [`Amount`]: a quantity of one asset, pointing one way (ADR-0017, ADR-0035).

use std::convert::Infallible;
use std::error::Error;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::asset::Asset;
use crate::ids::AssetId;
use kuatia_money::{Cent, OverflowError, ParseDecimalError};

/// Which way a quantity points.
///
/// A debit and a credit are opposite, so equal sides add their magnitudes and
/// opposite sides subtract them. A balance is therefore itself a directed
/// amount, and nothing applies a direction to a value, because the value never
/// lacks one.
///
/// A direction names one leg or one balance. It is not the normal side of an
/// account, which is
/// [`AccountFlags::CREDIT_NORMAL`](crate::AccountFlags::CREDIT_NORMAL) and
/// enforces nothing: a credit-normal account still takes debit legs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    /// Value leaving the account.
    Debit,
    /// Value arriving at the account.
    Credit,
}

impl Direction {
    /// The opposite direction, which is what a reversal and a counter-entry
    /// take.
    pub fn flip(self) -> Self {
        match self {
            Self::Debit => Self::Credit,
            Self::Credit => Self::Debit,
        }
    }

    /// True for [`Direction::Debit`].
    pub fn is_debit(self) -> bool {
        matches!(self, Self::Debit)
    }

    /// True for [`Direction::Credit`].
    pub fn is_credit(self) -> bool {
        matches!(self, Self::Credit)
    }
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Debit => write!(f, "debit"),
            Self::Credit => write!(f, "credit"),
        }
    }
}

/// A quantity of one asset, pointing one way.
///
/// A bare [`Cent`] adds to and compares with any other. So nothing stopped a
/// caller with two balances from an addition of dollars into euros. The asset
/// travels with the value, which makes that a rejected operation instead of a
/// wrong number. It also gives a decimal string a source for its precision.
///
/// The magnitude and the [`Direction`] are two fields, so a debit is a fact
/// about the quantity and never the sign of a number (ADR-0035). A negative
/// value is therefore not an amount at all: every public conversion refuses one,
/// and [`into_debit`](Self::into_debit) is how a debit is built.
/// [`checked_add`](Self::checked_add) adds two amounts of one side and
/// [`checked_net`](Self::checked_net) is the one operation that crosses
/// sides.
///
/// A bare quantity is a credit: `(500, usd)` and `("5.00", usd)` are both five
/// dollars arriving.
///
/// Built only through conversion, so an amount cannot exist without a
/// registered asset behind it. The value comes first and the asset second, the
/// way the money reads aloud.
///
/// A zero magnitude is always a credit. A direction without a magnitude
/// distinguishes no two amounts, and normalizing it is what keeps equality a
/// field compare and keeps a sum associative under it.
#[derive(Clone)]
pub struct Amount {
    asset: Arc<Asset>,
    magnitude: Cent,
    direction: Direction,
}

impl Amount {
    /// Nothing, of one asset. It stands on no side, so it is the identity of
    /// every operation here and seeds a fold of debits or of credits.
    pub fn zero(asset: Arc<Asset>) -> Self {
        Self {
            asset,
            magnitude: Cent::ZERO,
            direction: Direction::Credit,
        }
    }

    /// The one constructor, which holds both invariants: a magnitude is never
    /// negative, and a zero one is a credit.
    fn build(
        asset: Arc<Asset>,
        magnitude: Cent,
        direction: Direction,
    ) -> Result<Self, AmountError> {
        if magnitude.is_negative() {
            return Err(AmountError::NegativeMagnitude {
                value: magnitude.minor_units(),
            });
        }
        Ok(Self {
            asset,
            magnitude,
            direction: if magnitude.is_zero() {
                Direction::Credit
            } else {
                direction
            },
        })
    }

    /// The magnitude of `value` pointing `direction`, for a caller that already
    /// holds a non-negative integer. Takes the magnitude of what it is given,
    /// because every such caller folds magnitudes and a negative one would be a
    /// bug rather than a debit.
    pub(crate) fn directed(asset: Arc<Asset>, direction: Direction, value: Cent) -> Self {
        let magnitude = if value.is_negative() {
            value.saturating_neg()
        } else {
            value
        };
        Self {
            asset,
            magnitude,
            direction: if magnitude.is_zero() {
                Direction::Credit
            } else {
                direction
            },
        }
    }

    /// The amount a directed integer names, so the sign decides the direction.
    /// The one route that reads a sign, and the only producer of one in SQL is
    /// the grouped sum.
    pub(crate) fn from_signed(asset: Arc<Asset>, value: Cent) -> Self {
        if value.is_negative() {
            return Self {
                asset,
                magnitude: value.saturating_neg(),
                direction: Direction::Debit,
            };
        }
        Self {
            asset,
            magnitude: value,
            direction: Direction::Credit,
        }
    }

    /// The asset this is denominated in.
    pub fn asset(&self) -> &Arc<Asset> {
        &self.asset
    }

    /// The asset's id, which is what storage and the content address carry.
    pub fn asset_id(&self) -> AssetId {
        self.asset.id
    }

    /// The magnitude in minor units, which is never negative.
    /// [`direction`](Self::direction) carries which way it points. The widest
    /// money backing is 128 bits, so this is lossless whichever one is
    /// compiled in.
    pub fn minor_units(&self) -> i128 {
        self.magnitude.minor_units()
    }

    /// Which way this quantity points.
    pub fn direction(&self) -> Direction {
        self.direction
    }

    /// The same magnitude, pointing the other way, which is what a reversal and
    /// a counter-entry take.
    pub fn reversed(self) -> Self {
        let flipped = self.direction.flip();
        self.into_direction(flipped)
    }

    /// The same magnitude, as a debit.
    pub fn into_debit(self) -> Self {
        self.into_direction(Direction::Debit)
    }

    /// The same magnitude, as a credit.
    pub fn into_credit(self) -> Self {
        self.into_direction(Direction::Credit)
    }

    /// The same magnitude, pointing the way `direction` says. Consumes the
    /// amount, because the direction is a field and not a view of one.
    pub fn into_direction(mut self, direction: Direction) -> Self {
        self.direction = if self.magnitude.is_zero() {
            Direction::Credit
        } else {
            direction
        };
        self
    }

    /// The directed integer, negative for a debit. What an exact sum folds.
    pub(crate) fn cent(&self) -> Cent {
        match self.direction {
            Direction::Debit => self.magnitude.saturating_neg(),
            Direction::Credit => self.magnitude,
        }
    }

    pub(crate) fn magnitude_cent(&self) -> Cent {
        self.magnitude
    }

    /// True when the quantity is nothing.
    pub fn is_zero(&self) -> bool {
        self.magnitude.is_zero()
    }

    /// Add two amounts that point the same way, so the magnitudes add.
    ///
    /// A debit and a credit do not sum, so a mismatch is refused rather than
    /// netted: a caller that reaches here states that its operands share a
    /// side, and [`checked_net`](Self::checked_net) is the one operation that
    /// crosses sides.
    pub fn checked_add(&self, rhs: &Self) -> Result<Self, AmountError> {
        self.same_asset(rhs)?;
        self.same_direction(rhs)?;
        Self::build(
            Arc::clone(&self.asset),
            self.magnitude.checked_add(rhs.magnitude)?,
            self.side_of(rhs),
        )
    }

    /// Subtract an amount that points the same way, so the magnitudes subtract
    /// and the larger one decides the side. A credit of 300 less a credit of
    /// 500 is therefore a debit of 200.
    pub fn checked_sub(&self, rhs: &Self) -> Result<Self, AmountError> {
        self.same_asset(rhs)?;
        self.same_direction(rhs)?;
        if self.magnitude >= rhs.magnitude {
            return Self::build(
                Arc::clone(&self.asset),
                self.magnitude.checked_sub(rhs.magnitude)?,
                self.direction,
            );
        }
        Self::build(
            Arc::clone(&self.asset),
            rhs.magnitude.checked_sub(self.magnitude)?,
            rhs.direction.flip(),
        )
    }

    /// Combine two amounts whichever way each points, which is what a balance
    /// and a conservation check fold.
    ///
    /// Equal sides add their magnitudes and opposite sides subtract them, and
    /// the larger operand keeps its own side. So this is the one place the
    /// branch on direction lives, and no caller reads a sign to get it.
    pub fn checked_net(&self, rhs: &Self) -> Result<Self, AmountError> {
        self.same_asset(rhs)?;
        if self.direction == rhs.direction || self.is_zero() || rhs.is_zero() {
            return Self::build(
                Arc::clone(&self.asset),
                self.magnitude.checked_add(rhs.magnitude)?,
                self.side_of(rhs),
            );
        }
        let (larger, smaller) = if self.magnitude >= rhs.magnitude {
            (self, rhs)
        } else {
            (rhs, self)
        };
        Self::build(
            Arc::clone(&self.asset),
            larger.magnitude.checked_sub(smaller.magnitude)?,
            larger.direction,
        )
    }

    /// Fold amounts that must all be of `asset`, netting each against the
    /// running total. The asset is a parameter rather than taken from the first
    /// item, so an empty fold still has one.
    pub fn checked_net_sum(
        asset: Arc<Asset>,
        iter: impl IntoIterator<Item = Self>,
    ) -> Result<Self, AmountError> {
        let mut total = Self::zero(asset);
        for item in iter {
            total = total.checked_net(&item)?;
        }
        Ok(total)
    }

    fn same_asset(&self, rhs: &Self) -> Result<(), AmountError> {
        if self.asset.id == rhs.asset.id {
            return Ok(());
        }
        Err(AmountError::AssetMismatch {
            left: self.asset.id,
            right: rhs.asset.id,
        })
    }

    /// A zero magnitude stands on no side, so it combines with either. Without
    /// that, the credit zero of [`zero`](Self::zero) could not seed a fold of
    /// debits.
    fn same_direction(&self, rhs: &Self) -> Result<(), AmountError> {
        if self.direction == rhs.direction || self.is_zero() || rhs.is_zero() {
            return Ok(());
        }
        Err(AmountError::DirectionMismatch {
            left: self.direction,
            right: rhs.direction,
        })
    }

    /// The side the pair stands on, taken from whichever operand is non-zero.
    fn side_of(&self, rhs: &Self) -> Direction {
        if self.is_zero() {
            return rhs.direction;
        }
        self.direction
    }
}

/// Equality is by asset id, magnitude and direction. Two reads of the same
/// asset are the same asset. A comparison of the registry metadata would make
/// equality depend on when each side was loaded.
impl PartialEq for Amount {
    fn eq(&self, other: &Self) -> bool {
        self.asset.id == other.asset.id
            && self.magnitude == other.magnitude
            && self.direction == other.direction
    }
}

impl Eq for Amount {}

impl fmt::Debug for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Amount({} {})", self.cent(), self.asset.code)
    }
}

/// Formats at the own scale of the asset, names it by code, and names the
/// direction, so an amount cannot be printed at the wrong precision and cannot
/// lose which way it points. A thousands separator is a locale decision, and it
/// stays with the caller.
impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = match self.direction {
            Direction::Debit => "Dr",
            Direction::Credit => "Cr",
        };
        write!(
            f,
            "{} {} {tag}",
            self.asset.scale().format(self.magnitude),
            self.asset.code
        )
    }
}

/// The serialized form carries the whole asset, not just its id, so an amount
/// read back needs no registry to be whole again (ADR-0018). That is what makes
/// a stored posting self-describing.
///
/// The direction is its own field rather than the sign of the value, so a
/// reader of an older row fails on a missing field instead of taking every
/// debit leg for a credit (ADR-0035).
///
/// The content address is the exception. It hashes the id of the asset and the
/// directed value alone. So the identity of a transfer does not move when a code
/// or a symbol is written differently.
#[derive(Serialize, Deserialize)]
#[serde(rename = "Amount")]
struct AmountWire {
    asset: Asset,
    magnitude: Cent,
    direction: Direction,
}

impl Serialize for Amount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        AmountWire {
            asset: Asset::clone(&self.asset),
            magnitude: self.magnitude,
            direction: self.direction,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = AmountWire::deserialize(deserializer)?;
        Self::build(Arc::new(wire.asset), wire.magnitude, wire.direction)
            .map_err(serde::de::Error::custom)
    }
}

/// Why an amount could not be built or combined.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AmountError {
    /// Two amounts of different assets were combined. Each asset is its own
    /// conservation boundary, so there is no sum to give.
    AssetMismatch {
        /// Asset of the left operand.
        left: AssetId,
        /// Asset of the right operand.
        right: AssetId,
    },
    /// A debit and a credit were added or subtracted. The two are opposite, so
    /// the operation a caller named is not the one those sides take;
    /// [`Amount::checked_net`] is what combines them.
    DirectionMismatch {
        /// Side of the left operand.
        left: Direction,
        /// Side of the right operand.
        right: Direction,
    },
    /// The result left the range the money backing can hold.
    Overflow,
    /// The decimal string did not parse at the asset's scale.
    Parse(ParseDecimalError),
    /// A negative value was offered as an amount. A debit is a direction and
    /// never a sign, so the magnitude is taken as written and
    /// [`Amount::into_debit`] is what points it the other way.
    NegativeMagnitude {
        /// The value that was offered, in minor units.
        value: i128,
    },
}

impl fmt::Display for AmountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AssetMismatch { left, right } => {
                write!(f, "asset mismatch: {left:?} and {right:?}")
            }
            Self::DirectionMismatch { left, right } => {
                write!(f, "direction mismatch: a {left} and a {right} do not sum")
            }
            Self::Overflow => write!(f, "monetary amount overflow"),
            Self::Parse(e) => write!(f, "amount: {e}"),
            Self::NegativeMagnitude { value } => write!(
                f,
                "amount: {value} is negative; build a debit with into_debit"
            ),
        }
    }
}

impl Error for AmountError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Parse(e) => Some(e),
            Self::AssetMismatch { .. }
            | Self::DirectionMismatch { .. }
            | Self::Overflow
            | Self::NegativeMagnitude { .. } => None,
        }
    }
}

impl From<OverflowError> for AmountError {
    fn from(_: OverflowError) -> Self {
        Self::Overflow
    }
}

impl From<ParseDecimalError> for AmountError {
    fn from(e: ParseDecimalError) -> Self {
        Self::Parse(e)
    }
}

/// Lets an infallible conversion satisfy a bound that accepts a fallible one,
/// so `(asset, 500u32)` and `(asset, "5.00")` reach the same builder method.
impl From<Infallible> for AmountError {
    fn from(never: Infallible) -> Self {
        match never {}
    }
}

/// Build an amount of an asset from the side of the asset:
/// `usd.amount("100.00")?`. It is for a caller that holds the asset and does
/// not want to assemble a tuple.
///
/// Implemented for both [`Asset`] and `Arc<Asset>`, so it works on whatever a
/// caller has: a handle from
/// [`Ledger::asset`](../../kuatia/ledger/struct.Ledger.html), or a row the
/// registry listed. The `Arc` receiver shares the one row. The `Asset` one
/// clones it, which costs the two strings and nothing in identity, because an
/// amount compares by asset id.
///
/// This is a trait, so it has to be in scope. `kuatia::prelude::*` and
/// `kuatia_core::*` both bring it. Not named `new`, which would read as the
/// construction of an [`Asset`].
pub trait Denominate {
    /// An amount of this asset, in whichever form the value is already in.
    fn amount<V>(&self, value: V) -> Result<Amount, AmountError>
    where
        Amount: TryFrom<(V, Arc<Asset>)>,
        <Amount as TryFrom<(V, Arc<Asset>)>>::Error: Into<AmountError>;
}

impl Denominate for Arc<Asset> {
    fn amount<V>(&self, value: V) -> Result<Amount, AmountError>
    where
        Amount: TryFrom<(V, Arc<Asset>)>,
        <Amount as TryFrom<(V, Arc<Asset>)>>::Error: Into<AmountError>,
    {
        Amount::try_from((value, Arc::clone(self))).map_err(Into::into)
    }
}

impl Denominate for Asset {
    fn amount<V>(&self, value: V) -> Result<Amount, AmountError>
    where
        Amount: TryFrom<(V, Arc<Asset>)>,
        <Amount as TryFrom<(V, Arc<Asset>)>>::Error: Into<AmountError>,
    {
        Amount::try_from((value, Arc::new(self.clone()))).map_err(Into::into)
    }
}

/// The value comes first, the way the money reads aloud: `("50.00", usd)`. Each
/// conversion comes in two shapes. One takes the asset handle and the other
/// takes a reference to it. So a caller that passes the same asset to several
/// movements does not clone it at every call.
///
/// A signed integer converts fallibly, because a negative one is not an amount.
/// An unsigned one cannot be negative, so it converts infallibly, and the
/// blanket `TryFrom` of the standard library is what lets both reach
/// [`Denominate::amount`].
macro_rules! amount_conversions {
    (fallible $($value:ty),+) => {
        $(
            impl TryFrom<($value, Arc<Asset>)> for Amount {
                type Error = AmountError;

                fn try_from((value, asset): ($value, Arc<Asset>)) -> Result<Self, Self::Error> {
                    Self::build(asset, Cent::from(value), Direction::Credit)
                }
            }

            impl TryFrom<($value, &Arc<Asset>)> for Amount {
                type Error = AmountError;

                fn try_from((value, asset): ($value, &Arc<Asset>)) -> Result<Self, Self::Error> {
                    Self::try_from((value, Arc::clone(asset)))
                }
            }
        )+
    };
    (infallible $($value:ty),+) => {
        $(
            impl From<($value, Arc<Asset>)> for Amount {
                fn from((value, asset): ($value, Arc<Asset>)) -> Self {
                    Self {
                        asset,
                        magnitude: Cent::from(value),
                        direction: Direction::Credit,
                    }
                }
            }

            impl From<($value, &Arc<Asset>)> for Amount {
                fn from((value, asset): ($value, &Arc<Asset>)) -> Self {
                    Self::from((value, Arc::clone(asset)))
                }
            }
        )+
    };
}

amount_conversions!(fallible i64, i32, i8, Cent);
amount_conversions!(infallible u32, u8);

impl TryFrom<(i128, Arc<Asset>)> for Amount {
    type Error = AmountError;

    fn try_from((value, asset): (i128, Arc<Asset>)) -> Result<Self, Self::Error> {
        Self::build(asset, Cent::try_from(value)?, Direction::Credit)
    }
}

impl TryFrom<(i128, &Arc<Asset>)> for Amount {
    type Error = AmountError;

    fn try_from((value, asset): (i128, &Arc<Asset>)) -> Result<Self, Self::Error> {
        Self::try_from((value, Arc::clone(asset)))
    }
}

impl TryFrom<(&str, Arc<Asset>)> for Amount {
    type Error = AmountError;

    fn try_from((text, asset): (&str, Arc<Asset>)) -> Result<Self, Self::Error> {
        let value = asset.scale().parse(text)?;
        Self::build(asset, value, Direction::Credit)
    }
}

impl TryFrom<(&str, &Arc<Asset>)> for Amount {
    type Error = AmountError;

    fn try_from((text, asset): (&str, &Arc<Asset>)) -> Result<Self, Self::Error> {
        Self::try_from((text, Arc::clone(asset)))
    }
}

impl TryFrom<(String, Arc<Asset>)> for Amount {
    type Error = AmountError;

    fn try_from((text, asset): (String, Arc<Asset>)) -> Result<Self, Self::Error> {
        Self::try_from((text.as_str(), asset))
    }
}

impl TryFrom<(String, &Arc<Asset>)> for Amount {
    type Error = AmountError;

    fn try_from((text, asset): (String, &Arc<Asset>)) -> Result<Self, Self::Error> {
        Self::try_from((text.as_str(), Arc::clone(asset)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
    }

    fn btc() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(3), "BTC", "\u{20bf}", 8))
    }

    fn money(value: i64, asset: Arc<Asset>) -> Amount {
        Amount::try_from((value, asset)).expect("a non-negative test amount")
    }

    /// The same digits mean different quantities at different scales, which is
    /// the reason a string cannot be parsed without its asset.
    #[test]
    fn integers_are_minor_units_and_strings_are_decimal() {
        let from_int = money(500, usd());
        let from_str = Amount::try_from(("5.00", usd())).unwrap();
        assert_eq!(from_int, from_str);
        assert_eq!(from_int.minor_units(), 500);
        assert_eq!(
            Amount::try_from(("5.00", btc())).unwrap().minor_units(),
            500_000_000
        );
    }

    #[test]
    fn a_string_finer_than_the_asset_is_refused() {
        let err = Amount::try_from(("5.001", usd())).unwrap_err();
        assert!(matches!(err, AmountError::Parse(_)));
        assert!(Amount::try_from(("5.001", btc())).is_ok());
    }

    #[test]
    fn mismatched_assets_do_not_combine() {
        let dollars = money(500, usd());
        let coins = money(500, btc());
        assert_eq!(
            dollars.checked_add(&coins),
            Err(AmountError::AssetMismatch {
                left: AssetId::new(1),
                right: AssetId::new(3),
            })
        );
        assert_eq!(
            coins.checked_sub(&dollars),
            Err(AmountError::AssetMismatch {
                left: AssetId::new(3),
                right: AssetId::new(1),
            })
        );
    }

    #[test]
    fn same_asset_arithmetic_keeps_the_asset() {
        let sum = money(500, usd()).checked_add(&money(250, usd())).unwrap();
        assert_eq!(sum, money(750, usd()));
        assert_eq!(sum.asset_id(), AssetId::new(1));
        assert_eq!(sum.clone().reversed().minor_units(), 750);
        assert_eq!(sum.reversed().direction(), Direction::Debit);
    }

    /// A debit nets against a credit, which is what makes a balance a directed
    /// amount and not a second type.
    #[test]
    fn a_debit_and_a_credit_net() {
        let netted = money(500, usd())
            .into_debit()
            .checked_net(&money(300, usd()))
            .unwrap();
        assert_eq!(netted.minor_units(), 200);
        assert_eq!(netted.direction(), Direction::Debit);
        assert!(
            money(500, usd())
                .into_debit()
                .checked_net(&money(500, usd()))
                .unwrap()
                .is_zero()
        );
    }

    /// The larger operand keeps its own side, so a net is not biased towards
    /// the left one.
    #[test]
    fn the_larger_side_wins_a_net() {
        let credit_wins = money(500, usd())
            .checked_net(&money(300, usd()).into_debit())
            .unwrap();
        assert_eq!(credit_wins.minor_units(), 200);
        assert_eq!(credit_wins.direction(), Direction::Credit);

        let debit_wins = money(300, usd())
            .checked_net(&money(500, usd()).into_debit())
            .unwrap();
        assert_eq!(debit_wins.minor_units(), 200);
        assert_eq!(debit_wins.direction(), Direction::Debit);
    }

    /// A debit and a credit do not sum. The caller that means to combine them
    /// has to say so, which is what keeps a column that must total from
    /// cancelling instead.
    #[test]
    fn a_debit_and_a_credit_do_not_add() {
        let expected = Err(AmountError::DirectionMismatch {
            left: Direction::Debit,
            right: Direction::Credit,
        });
        assert_eq!(
            money(500, usd())
                .into_debit()
                .checked_add(&money(300, usd())),
            expected
        );
        assert_eq!(
            money(500, usd())
                .into_debit()
                .checked_sub(&money(300, usd())),
            expected
        );
    }

    /// A zero magnitude stands on no side, so it seeds a fold of either. The
    /// debit slot of a gross pair starts as a credit zero and depends on this.
    #[test]
    fn a_zero_adds_to_either_side() {
        let onto_debit = Amount::zero(usd())
            .checked_add(&money(500, usd()).into_debit())
            .unwrap();
        assert_eq!(onto_debit, money(500, usd()).into_debit());

        let onto_credit = Amount::zero(usd()).checked_add(&money(500, usd())).unwrap();
        assert_eq!(onto_credit, money(500, usd()));

        let from_debit = money(500, usd())
            .into_debit()
            .checked_add(&Amount::zero(usd()))
            .unwrap();
        assert_eq!(from_debit, money(500, usd()).into_debit());
    }

    /// A subtraction that crosses zero points the other way, and never offers a
    /// negative magnitude to the constructor.
    #[test]
    fn a_subtraction_past_zero_flips_the_side() {
        let flipped = money(300, usd()).checked_sub(&money(500, usd())).unwrap();
        assert_eq!(flipped.minor_units(), 200);
        assert_eq!(flipped.direction(), Direction::Debit);

        let from_zero = Amount::zero(usd())
            .checked_sub(&money(500, usd()).into_debit())
            .unwrap();
        assert_eq!(from_zero, money(500, usd()));
    }

    /// The asset is a parameter so an empty fold still has one, and a stray
    /// asset in the middle is caught rather than added.
    #[test]
    fn checked_net_sum_carries_the_asset_through_an_empty_run() {
        assert_eq!(
            Amount::checked_net_sum(usd(), Vec::new()).unwrap(),
            Amount::zero(usd())
        );
        assert_eq!(
            Amount::checked_net_sum(usd(), [money(100, usd()), money(25, usd())]).unwrap(),
            money(125, usd())
        );
        assert_eq!(
            Amount::checked_net_sum(usd(), [money(100, usd()), money(25, usd()).into_debit()])
                .unwrap(),
            money(75, usd())
        );
        assert_eq!(
            Amount::checked_net_sum(usd(), [money(100, usd()), money(1, btc())]),
            Err(AmountError::AssetMismatch {
                left: AssetId::new(1),
                right: AssetId::new(3),
            })
        );
    }

    #[test]
    fn i128_out_of_range_is_an_overflow() {
        assert_eq!(
            Amount::try_from((650i128, usd())).unwrap(),
            money(650, usd())
        );
        if let Some(beyond) = i128::from(i64::MAX).checked_add(1) {
            let too_big = Amount::try_from((beyond, usd()));
            #[cfg(not(feature = "i128"))]
            assert_eq!(too_big, Err(AmountError::Overflow));
            #[cfg(feature = "i128")]
            assert!(too_big.is_ok());
        }
    }

    /// A direction is a fact about the quantity, so a negative number is not an
    /// amount at any public entry point.
    #[test]
    fn a_negative_value_is_not_an_amount() {
        assert_eq!(
            Amount::try_from((-500, usd())),
            Err(AmountError::NegativeMagnitude { value: -500 })
        );
        assert_eq!(
            Amount::try_from((-500i128, usd())),
            Err(AmountError::NegativeMagnitude { value: -500 })
        );
        assert_eq!(
            Amount::try_from(("-5.00", usd())),
            Err(AmountError::NegativeMagnitude { value: -500 })
        );
        assert_eq!(
            Amount::try_from((String::from("-5.00"), &usd())),
            Err(AmountError::NegativeMagnitude { value: -500 })
        );
        assert!(matches!(
            usd().amount(-1),
            Err(AmountError::NegativeMagnitude { .. })
        ));
    }

    /// Nothing points anywhere, so a zero amount is a credit whichever route
    /// built it. That is what keeps a sum associative under equality.
    #[test]
    fn a_zero_magnitude_is_always_a_credit() {
        assert_eq!(Amount::zero(usd()).direction(), Direction::Credit);
        assert_eq!(money(0, usd()).direction(), Direction::Credit);
        assert_eq!(
            Amount::zero(usd()).into_debit().direction(),
            Direction::Credit
        );
        assert_eq!(
            Amount::zero(usd()).reversed().direction(),
            Direction::Credit
        );
        assert_eq!(
            Amount::try_from(("0.00", usd())).unwrap(),
            Amount::zero(usd())
        );
    }

    #[test]
    fn a_direction_conversion_is_idempotent_and_a_reversal_is_an_involution() {
        let debit = money(500, usd()).into_debit();
        assert_eq!(debit.clone().into_debit(), debit);
        assert_eq!(debit.clone().reversed().reversed(), debit);
        assert_eq!(debit.clone().into_credit(), money(500, usd()));
        assert_eq!(
            debit.into_direction(Direction::Credit),
            money(500, usd()).into_direction(Direction::Credit)
        );
    }

    #[test]
    fn display_uses_the_asset_scale_and_code_and_names_the_direction() {
        assert_eq!(money(65_000, usd()).to_string(), "650.00 USD Cr");
        assert_eq!(
            money(65_000, usd()).into_debit().to_string(),
            "650.00 USD Dr",
            "a debit prints its magnitude and says so, rather than a minus"
        );
        assert_eq!(money(150_000_000, btc()).to_string(), "1.50000000 BTC Cr");
        assert_eq!(format!("{:?}", money(65_000, usd())), "Amount(65000 USD)");
        assert_eq!(
            format!("{:?}", money(65_000, usd()).into_debit()),
            "Amount(-65000 USD)"
        );
    }

    /// A reference reaches the same conversions, so a caller that passes one
    /// asset to several movements does not clone the handle at every call.
    #[test]
    fn a_reference_to_the_asset_converts_too() {
        let usd = usd();
        let from_ref = Amount::try_from(("5.00", &usd)).unwrap();
        assert_eq!(from_ref, Amount::try_from((500, &usd)).unwrap());
        assert_eq!(
            from_ref,
            Amount::try_from((Cent::from(500), usd.clone())).unwrap()
        );
        assert_eq!(Amount::try_from((500i128, &usd)).unwrap(), from_ref);
        assert_eq!(
            Amount::try_from((String::from("5.00"), &usd)).unwrap(),
            from_ref
        );
        assert_eq!(Amount::from((500u32, &usd)), from_ref);
    }

    /// `usd.amount(..)` is the same conversion from the other side, for a
    /// caller that holds the asset and does not want to build a tuple. It reads
    /// the same whether that caller holds the shared handle or a row of its
    /// own.
    #[test]
    fn denominate_builds_from_the_asset() {
        let usd = usd();
        assert_eq!(usd.amount("5.00").unwrap(), money(500, usd.clone()));
        assert_eq!(usd.amount(500).unwrap(), money(500, usd.clone()));
        assert_eq!(usd.amount(500u32).unwrap(), money(500, usd.clone()));
        assert_eq!(
            usd.amount(Cent::from(500)).unwrap(),
            money(500, usd.clone())
        );
        assert!(matches!(usd.amount("5.001"), Err(AmountError::Parse(_))));

        // A bare row works too, which is what a caller holds after listing the
        // registry; an amount compares by asset id, so the two agree.
        let row = Asset::new(AssetId::new(1), "USD", "$", 2);
        assert_eq!(row.amount("5.00").unwrap(), usd.amount("5.00").unwrap());
        assert_eq!(row.amount(500).unwrap(), money(500, usd));
    }

    /// A fraction shorter than the scale of the asset is padded and not
    /// rejected. A two-decimal asset reads "100.0" as ten thousand minor units.
    #[test]
    fn a_short_fraction_pads_to_the_scale() {
        assert_eq!(usd().amount("100.0").unwrap().minor_units(), 10_000);
        assert_eq!(usd().amount("100").unwrap().minor_units(), 10_000);
        assert_eq!(btc().amount("1.5").unwrap().minor_units(), 150_000_000);
    }

    /// The asset travels with the value, so a stored amount decodes without a
    /// registry and cannot come back at the wrong scale. The direction is its
    /// own field, so a debit cannot be read as a credit.
    #[test]
    fn round_trips_through_serde_carrying_its_asset_and_its_direction() {
        let amount = money(650, usd()).into_debit();
        let json = serde_json::to_string(&amount).unwrap();
        assert_eq!(
            json,
            r#"{"asset":{"id":1,"code":"USD","symbol":"$","decimals":2},"magnitude":"650","direction":"Debit"}"#
        );

        let back: Amount = serde_json::from_str(&json).unwrap();
        assert_eq!(back, amount);
        assert_eq!(back.asset().decimals, 2);
        assert_eq!(back.to_string(), "6.50 USD Dr");
    }

    /// The older wire carried one signed value. Two required fields where that
    /// row has one is what makes an older record fail loudly, rather than drop
    /// a key and read every debit leg as a credit.
    #[test]
    fn a_row_of_the_older_wire_fails_to_decode() {
        let legacy = r#"{"asset":{"id":1,"code":"USD","symbol":"$","decimals":2},"value":"-650"}"#;
        let err = serde_json::from_str::<Amount>(legacy).unwrap_err();
        assert!(err.to_string().contains("magnitude"), "{err}");
    }

    /// A negative magnitude on the wire is refused rather than normalized,
    /// because a stored row that holds one disagrees with its own direction
    /// field.
    #[test]
    fn a_negative_magnitude_on_the_wire_is_refused() {
        let row = r#"{"asset":{"id":1,"code":"USD","symbol":"$","decimals":2},"magnitude":"-650","direction":"Credit"}"#;
        let err = serde_json::from_str::<Amount>(row).unwrap_err();
        assert!(err.to_string().contains("negative"), "{err}");
    }
}
