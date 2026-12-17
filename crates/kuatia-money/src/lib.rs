//! Monetary amounts for the Kuatia ledger.
//!
//! [`Cent`] is a signed amount in an asset's smallest unit. It wraps an integer
//! whose width is an internal detail: the public API never names the backing
//! type, and no serialized form reveals it. The backing is chosen once at
//! compile time through the [`Backing`] alias, which defaults to `i64` and
//! switches to `i128` under the `i128` cargo feature. A new width is a single
//! [`CentBacking`] impl plus one line on [`Backing`]; nothing downstream
//! changes.
//!
//! All arithmetic is checked. Addition, subtraction and negation return
//! [`OverflowError`] and never wrap, so the conservation sum of the ledger can
//! never silently round or overflow.
//!
//! A `Cent` has two fixed 16-byte forms. Both are independent of the backing,
//! and they are deliberately different from each other.
//! [`to_canonical_bytes`](Cent::to_canonical_bytes) is the content-addressed
//! hash preimage. [`to_storage_bytes`](Cent::to_storage_bytes) is what a
//! database stores, ordered so a byte-wise comparison matches the numeric one.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::error::Error;
use std::fmt;
use std::str::FromStr;

// ---------------------------------------------------------------------------
// Backing selection
// ---------------------------------------------------------------------------

/// The integer type backing every [`Cent`]. `i64` by default; `i128` under the
/// `i128` cargo feature. This is the single point where the money width is
/// chosen, and it is never named in a public signature.
#[cfg(not(feature = "i128"))]
pub type Backing = i64;

/// The integer type backing every [`Cent`]. `i64` by default; `i128` under the
/// `i128` cargo feature. This is the single point where the money width is
/// chosen, and it is never named in a public signature.
#[cfg(feature = "i128")]
pub type Backing = i128;

// ---------------------------------------------------------------------------
// CentBacking — the swap surface
// ---------------------------------------------------------------------------

/// The contract an integer must satisfy to back a [`Cent`]. Implemented for
/// `i64` and `i128`; implement it for another integer to add a new money width.
///
/// It carries only the width-dependent primitives [`Cent`] needs: the canonical
/// 16-byte widen, the decimal scale, the parse, and the absolute division.
/// Plain checked add/sub/neg are used directly on the concrete backing.
pub trait CentBacking: Copy + Ord + Default + fmt::Display {
    /// The additive identity (zero) for this backing.
    const ZERO: Self;

    /// Ten raised to `exp`, or `None` on overflow. Used to scale decimals.
    fn ten_pow(exp: u32) -> Option<Self>;

    /// Parse a base-10 signed integer string, or `None` if it is not valid.
    fn parse_str(s: &str) -> Option<Self>;

    /// Widen to `i128` for the fixed-width canonical encoding.
    fn to_i128(self) -> i128;

    /// Narrow from `i128`, or `None` if the value does not fit this backing.
    fn try_from_i128(v: i128) -> Option<Self>;

    /// Divide the absolute value of `self` by the absolute value of `d`, and
    /// give back `(quotient, remainder)` as unsigned `u128`. Returns `(0, 0)`
    /// when `d` is zero. Used to split a value into whole and fractional parts
    /// for display.
    fn div_rem_abs(self, d: Self) -> (u128, u128);
}

impl CentBacking for i64 {
    const ZERO: Self = 0;

    fn ten_pow(exp: u32) -> Option<Self> {
        10i64.checked_pow(exp)
    }

    fn parse_str(s: &str) -> Option<Self> {
        s.parse().ok()
    }

    fn to_i128(self) -> i128 {
        self as i128
    }

    fn try_from_i128(v: i128) -> Option<Self> {
        i64::try_from(v).ok()
    }

    fn div_rem_abs(self, d: Self) -> (u128, u128) {
        let dd = d.unsigned_abs() as u128;
        if dd == 0 {
            return (0, 0);
        }
        let a = self.unsigned_abs() as u128;
        (a / dd, a % dd)
    }
}

impl CentBacking for i128 {
    const ZERO: Self = 0;

    fn ten_pow(exp: u32) -> Option<Self> {
        10i128.checked_pow(exp)
    }

    fn parse_str(s: &str) -> Option<Self> {
        s.parse().ok()
    }

    fn to_i128(self) -> i128 {
        self
    }

    fn try_from_i128(v: i128) -> Option<Self> {
        Some(v)
    }

    fn div_rem_abs(self, d: Self) -> (u128, u128) {
        let dd = d.unsigned_abs();
        if dd == 0 {
            return (0, 0);
        }
        let a = self.unsigned_abs();
        (a / dd, a % dd)
    }
}

// ---------------------------------------------------------------------------
// Storage encoding
// ---------------------------------------------------------------------------

/// Encode a raw `i128` in the order-preserving 16-byte storage form. It is
/// two's-complement big-endian with the sign bit flipped, so a byte-wise
/// (`memcmp`) comparison of two encodings matches the numeric order of the
/// values.
///
/// The width is fixed at 128 bits whatever the active [`Backing`] is. So a
/// stored amount does not change shape when the `i128` feature is toggled. A
/// backend that folds these encodings (the SQLite `kuatia_i128_sum` aggregate)
/// can also do so at full width. Distinct from the canonical hash encoding: see
/// [`Cent::to_storage_bytes`].
pub fn encode_storage_i128(value: i128) -> [u8; 16] {
    let mut bytes = value.to_be_bytes();
    bytes[0] ^= 0x80;
    bytes
}

/// Decode a raw `i128` from the 16-byte storage form produced by
/// [`encode_storage_i128`]. Total: every 16-byte sequence is a valid encoding.
pub fn decode_storage_i128(bytes: &[u8; 16]) -> i128 {
    let mut bytes = *bytes;
    bytes[0] ^= 0x80;
    i128::from_be_bytes(bytes)
}

// ---------------------------------------------------------------------------
// Cent — stored monetary amount
// ---------------------------------------------------------------------------

/// A monetary amount in the smallest unit of one asset (cents, satoshis, …).
///
/// The backing integer is private and its width is hidden. Read a `Cent` with
/// [`Display`](fmt::Display)/[`to_string`](ToString::to_string), or parse one
/// with [`FromStr`]. Compare with [`Ord`], and do arithmetic only through the
/// checked methods. Serde round-trips it as a string, so no serialized form
/// reveals the width.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Cent(Backing);

/// Returned when a [`Cent`] arithmetic operation would overflow or underflow,
/// or when a value does not fit the active backing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverflowError;

impl fmt::Display for OverflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "monetary amount overflow")
    }
}

impl Error for OverflowError {}

/// Returned when a string cannot be parsed into a [`Cent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseCentError;

impl fmt::Display for ParseCentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid monetary amount")
    }
}

impl Error for ParseCentError {}

impl Cent {
    /// The zero amount.
    pub const ZERO: Cent = Cent(0);

    /// Returns `true` if the amount is strictly positive.
    pub fn is_positive(self) -> bool {
        self.0 > 0
    }

    /// Returns `true` if the amount is strictly negative.
    pub fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// Returns `true` if the amount is zero.
    pub fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// Checked addition, which returns [`OverflowError`] on overflow.
    pub fn checked_add(self, rhs: Self) -> Result<Self, OverflowError> {
        self.0.checked_add(rhs.0).map(Cent).ok_or(OverflowError)
    }

    /// Checked subtraction, which returns [`OverflowError`] on underflow.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, OverflowError> {
        self.0.checked_sub(rhs.0).map(Cent).ok_or(OverflowError)
    }

    /// Checked negation, which returns [`OverflowError`] at the minimum of the
    /// backing.
    pub fn checked_neg(self) -> Result<Self, OverflowError> {
        self.0.checked_neg().map(Cent).ok_or(OverflowError)
    }

    /// Negate a value, with the minimum of the backing held at the minimum
    /// instead of wrapping. A posting magnitude is non-negative by
    /// construction, so a caller that negates one never reaches the minimum.
    /// This exists so the signed form of a posting needs no `Result` on the
    /// hash preimage path, which returns bytes.
    pub fn saturating_neg(self) -> Self {
        Cent(self.0.saturating_neg())
    }

    /// Sum an iterator of `Cent` values, with a check for overflow.
    pub fn checked_sum(iter: impl IntoIterator<Item = Self>) -> Result<Self, OverflowError> {
        let mut sum = Cent::ZERO;
        for x in iter {
            sum = sum.checked_add(x)?;
        }
        Ok(sum)
    }

    /// The value as a plain integer in minor units. The widest backing is 128
    /// bits, so this is lossless whichever one is compiled in. It is also how a
    /// caller that cannot name [`Cent`] still reads the number.
    pub fn minor_units(self) -> i128 {
        self.0.to_i128()
    }

    /// The canonical 16-byte big-endian encoding (sign-extended), used for the
    /// content address. The width is fixed whatever the backing is, so the same
    /// amount hashes identically under any backing.
    pub fn to_canonical_bytes(self) -> [u8; 16] {
        self.0.to_i128().to_be_bytes()
    }

    /// Decode a [`Cent`] from its canonical 16-byte encoding. Returns
    /// [`OverflowError`] if the value does not fit the active backing.
    pub fn from_canonical_bytes(bytes: &[u8; 16]) -> Result<Self, OverflowError> {
        Backing::try_from_i128(i128::from_be_bytes(*bytes))
            .map(Cent)
            .ok_or(OverflowError)
    }

    /// The 16-byte order-preserving storage encoding. It is two's-complement
    /// big-endian with the sign bit flipped, so a byte-wise (`memcmp`)
    /// comparison of two encodings matches the numeric order of the amounts.
    /// SQLite compares `BLOB`s that way, which is what lets a stored amount be
    /// ordered and range-filtered.
    ///
    /// This is a storage format only, deliberately distinct from
    /// [`to_canonical_bytes`](Self::to_canonical_bytes), which owns the hash
    /// preimage and is frozen by the canonical version. The width is 16 bytes
    /// whatever the active backing, so the column type does not depend on the
    /// `i128` feature.
    pub fn to_storage_bytes(self) -> [u8; 16] {
        encode_storage_i128(self.0.to_i128())
    }

    /// Decode a [`Cent`] from its 16-byte storage encoding. Returns
    /// [`OverflowError`] if the value does not fit the active backing. So a
    /// database written under the `i128` backing fails loudly when it is read
    /// under the default `i64` one, and it truncates nothing.
    pub fn from_storage_bytes(bytes: &[u8; 16]) -> Result<Self, OverflowError> {
        Backing::try_from_i128(decode_storage_i128(bytes))
            .map(Cent)
            .ok_or(OverflowError)
    }
}

impl From<i64> for Cent {
    fn from(v: i64) -> Self {
        Cent(v as Backing)
    }
}

impl From<i32> for Cent {
    fn from(v: i32) -> Self {
        Cent(v as Backing)
    }
}

impl From<u32> for Cent {
    fn from(v: u32) -> Self {
        Cent(v as Backing)
    }
}

impl From<u8> for Cent {
    fn from(v: u8) -> Self {
        Cent(v as Backing)
    }
}

impl From<i8> for Cent {
    fn from(v: i8) -> Self {
        Cent(v as Backing)
    }
}

/// Fallible because the default `i64` backing holds only part of the `i128`
/// range. A value that does not fit is a different amount, and not one to
/// round.
impl TryFrom<i128> for Cent {
    type Error = OverflowError;

    fn try_from(v: i128) -> Result<Self, Self::Error> {
        Backing::try_from_i128(v).map(Cent).ok_or(OverflowError)
    }
}

impl fmt::Debug for Cent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cent({})", self.0)
    }
}

impl fmt::Display for Cent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for Cent {
    type Err = ParseCentError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Backing::parse_str(s).map(Cent).ok_or(ParseCentError)
    }
}

impl Serialize for Cent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Cent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Scale: human-friendly parser/formatter (not stored)
// ---------------------------------------------------------------------------

/// A fixed number of decimal places. It converts between a decimal string a
/// person would write and the [`Cent`] the ledger stores. Never persisted:
/// scale is a presentation concern and lives neither on the value nor on the
/// asset (ADR-0004).
pub struct Scale {
    decimals: u8,
}

/// Error returned when a parse of an amount string fails.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseDecimalError {
    /// The input string is not a valid number.
    InvalidFormat(String),
    /// Too many decimal places for the configured precision.
    TooManyDecimals {
        /// Maximum allowed decimal places.
        max: u8,
        /// Number of decimal places found in the input.
        found: usize,
    },
}

impl fmt::Display for ParseDecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat(s) => write!(f, "invalid amount format: {s}"),
            Self::TooManyDecimals { max, found } => {
                write!(f, "too many decimals: max {max}, found {found}")
            }
        }
    }
}

impl Error for ParseDecimalError {}

impl Scale {
    /// Create a scale with the given number of decimal places.
    pub fn new(decimals: u8) -> Self {
        Self { decimals }
    }

    /// Parses a decimal string into a [`Cent`] value.
    pub fn parse(&self, s: &str) -> Result<Cent, ParseDecimalError> {
        let s = s.trim();
        let (negative, s) = if let Some(rest) = s.strip_prefix('-') {
            (true, rest)
        } else {
            (false, s.strip_prefix('+').unwrap_or(s))
        };
        // One sign only. The integer parser below accepts a sign of its own, so
        // without this `--5` would strip one, parse `-5`, then negate it back to
        // a positive five: a malformed amount entering as a real one.
        if !s.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return Err(ParseDecimalError::InvalidFormat(s.to_string()));
        }

        let (whole_str, frac_str) = if let Some((w, f)) = s.split_once('.') {
            (w, f)
        } else {
            (s, "")
        };

        if whole_str.is_empty() && frac_str.is_empty() {
            return Err(ParseDecimalError::InvalidFormat(s.to_string()));
        }

        let whole: Backing = if whole_str.is_empty() {
            Backing::ZERO
        } else {
            Backing::parse_str(whole_str)
                .ok_or_else(|| ParseDecimalError::InvalidFormat(s.to_string()))?
        };

        if frac_str.len() > self.decimals as usize {
            return Err(ParseDecimalError::TooManyDecimals {
                max: self.decimals,
                found: frac_str.len(),
            });
        }

        if !frac_str.is_empty() && !frac_str.chars().all(|c| c.is_ascii_digit()) {
            return Err(ParseDecimalError::InvalidFormat(s.to_string()));
        }

        let frac: Backing = if frac_str.is_empty() {
            Backing::ZERO
        } else {
            let padded = format!("{:0<width$}", frac_str, width = self.decimals as usize);
            Backing::parse_str(&padded)
                .ok_or_else(|| ParseDecimalError::InvalidFormat(s.to_string()))?
        };

        let multiplier = Backing::ten_pow(self.decimals as u32)
            .ok_or_else(|| ParseDecimalError::InvalidFormat(s.to_string()))?;
        let value = whole
            .checked_mul(multiplier)
            .and_then(|v| v.checked_add(frac))
            .ok_or_else(|| ParseDecimalError::InvalidFormat(s.to_string()))?;

        let value = if negative {
            value
                .checked_neg()
                .ok_or_else(|| ParseDecimalError::InvalidFormat(s.to_string()))?
        } else {
            value
        };
        Ok(Cent(value))
    }

    /// Formats a [`Cent`] value as a decimal string.
    pub fn format(&self, cent: Cent) -> String {
        if self.decimals == 0 {
            return cent.to_string();
        }

        let Some(multiplier) = Backing::ten_pow(self.decimals as u32) else {
            return cent.to_string();
        };

        let negative = cent.is_negative();
        let (whole, frac) = cent.0.div_rem_abs(multiplier);

        let sign = if negative { "-" } else { "" };
        format!(
            "{sign}{whole}.{frac:0>width$}",
            width = self.decimals as usize
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_math_overflows_to_error() {
        let max = Cent::from_str(&Backing::MAX.to_string()).unwrap();
        assert_eq!(max.checked_add(Cent::from(1)), Err(OverflowError));
        let min = Cent::from_str(&Backing::MIN.to_string()).unwrap();
        assert_eq!(min.checked_neg(), Err(OverflowError));
        assert_eq!(Cent::from(2).checked_sub(Cent::from(5)), Ok(Cent::from(-3)));
    }

    #[test]
    fn try_from_i128_is_range_checked() {
        assert_eq!(Cent::try_from(650i128), Ok(Cent::from(650)));
        assert_eq!(Cent::try_from(-650i128), Ok(Cent::from(-650)));
        if let Some(beyond) = Backing::MAX.to_i128().checked_add(1) {
            assert_eq!(Cent::try_from(beyond), Err(OverflowError));
        }
    }

    #[test]
    fn string_round_trip() {
        for v in [-1234i64, 0, 1, 500, i64::from(i32::MAX)] {
            let c = Cent::from(v);
            assert_eq!(Cent::from_str(&c.to_string()), Ok(c));
        }
    }

    #[test]
    fn serde_is_a_string() {
        let c = Cent::from(-50);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(json, "\"-50\"");
        assert_eq!(serde_json::from_str::<Cent>(&json).unwrap(), c);
    }

    #[test]
    fn canonical_bytes_are_16_and_round_trip() {
        let c = Cent::from(500);
        let bytes = c.to_canonical_bytes();
        assert_eq!(bytes.len(), 16);
        assert_eq!(Cent::from_canonical_bytes(&bytes), Ok(c));
    }

    #[test]
    fn canonical_bytes_are_width_independent() {
        // 500 encodes the same 16 bytes whether the backing is i64 or i128.
        let expected = 500i128.to_be_bytes();
        assert_eq!(Cent::from(500).to_canonical_bytes(), expected);
    }

    #[test]
    fn from_canonical_bytes_rejects_out_of_range() {
        // A value larger than i64::MAX only fits when the backing is i128.
        let big = (i128::from(i64::MAX)) + 1;
        let bytes = big.to_be_bytes();
        let decoded = Cent::from_canonical_bytes(&bytes);
        if cfg!(feature = "i128") {
            assert!(decoded.is_ok());
        } else {
            assert_eq!(decoded, Err(OverflowError));
        }
    }

    /// A second sign is a malformed amount, not a double negative. Before this
    /// was checked, `--5` parsed as a positive five.
    #[test]
    fn a_second_sign_is_refused() {
        let scale = Scale::new(2);
        for input in ["--5", "-+5", "--5.00", "+-5", "- 5"] {
            assert!(
                scale.parse(input).is_err(),
                "{input:?} should not parse as an amount"
            );
        }
        assert_eq!(scale.parse("-5"), Ok(Cent::from(-500)));
        assert_eq!(scale.parse("+5"), Ok(Cent::from(500)));
    }

    #[test]
    fn scale_parse_format_round_trip() {
        let amt = Scale::new(2);
        assert_eq!(amt.parse("12.34").unwrap(), Cent::from(1234));
        assert_eq!(amt.parse("-0.05").unwrap(), Cent::from(-5));
        assert_eq!(amt.format(Cent::from(1234)), "12.34");
        assert_eq!(amt.format(Cent::from(-5)), "-0.05");
        assert_eq!(Scale::new(0).format(Cent::from(700)), "700");
    }

    #[test]
    fn storage_bytes_round_trip() {
        let extremes = [
            Cent::from_str(&Backing::MIN.to_string()).unwrap(),
            Cent::from_str(&Backing::MAX.to_string()).unwrap(),
        ];
        for c in [
            Cent::from(0),
            Cent::from(1),
            Cent::from(-1),
            Cent::from(1234),
        ]
        .into_iter()
        .chain(extremes)
        {
            assert_eq!(Cent::from_storage_bytes(&c.to_storage_bytes()), Ok(c));
        }
    }

    #[test]
    fn storage_bytes_are_16_and_zero_is_midpoint() {
        let zero = Cent::ZERO.to_storage_bytes();
        assert_eq!(zero.len(), 16);
        let mut expected = [0u8; 16];
        expected[0] = 0x80;
        assert_eq!(zero, expected);
    }

    #[test]
    fn storage_bytes_preserve_order() {
        let mut values = [
            Cent::from_str(&Backing::MIN.to_string()).unwrap(),
            Cent::from(-1000),
            Cent::from(-1),
            Cent::ZERO,
            Cent::from(1),
            Cent::from(1000),
            Cent::from_str(&Backing::MAX.to_string()).unwrap(),
        ];
        values.sort();
        let encoded: Vec<[u8; 16]> = values.iter().map(|c| c.to_storage_bytes()).collect();
        let mut sorted = encoded.clone();
        sorted.sort();
        assert_eq!(encoded, sorted);
    }

    #[test]
    fn storage_encoding_differs_from_canonical_encoding() {
        for v in [0i32, 1, -1, 500] {
            let c = Cent::from(v);
            assert_ne!(c.to_storage_bytes(), c.to_canonical_bytes());
        }
    }

    #[test]
    fn from_storage_bytes_rejects_out_of_range() {
        let big = i128::from(i64::MAX) + 1;
        let decoded = Cent::from_storage_bytes(&encode_storage_i128(big));
        if cfg!(feature = "i128") {
            assert!(decoded.is_ok());
        } else {
            assert_eq!(decoded, Err(OverflowError));
        }
    }
}
