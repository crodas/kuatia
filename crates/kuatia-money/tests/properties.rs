//! Property tests over the money encodings and the checked arithmetic.
//!
//! The storage codec is the one piece in the tree whose failure is silent
//! (ADR-0042). ADR-0016 lets the database compare and order an amount column
//! directly, and that rests on one claim: the byte order of the encoding equals
//! the numeric order of the value. A single inversion would corrupt `MIN`,
//! `MAX`, `ORDER BY` and every range predicate, and nothing would report an
//! error.

#![allow(missing_docs)]

use kuatia_money::{Cent, Scale, decode_storage_i128, encode_storage_i128};
use proptest::prelude::*;

proptest! {
    /// The claim ADR-0016 rests on. A byte-wise comparison of two encodings
    /// must agree with the numeric comparison of the two values, for every
    /// pair.
    #[test]
    fn the_byte_order_of_the_storage_codec_is_the_numeric_order(a: i128, b: i128) {
        prop_assert_eq!(
            encode_storage_i128(a).cmp(&encode_storage_i128(b)),
            a.cmp(&b),
            "the encodings of {} and {} order the wrong way",
            a,
            b
        );
    }

    /// The codec round-trips every value, so nothing read back differs from
    /// what was written.
    #[test]
    fn the_storage_codec_round_trips(value: i128) {
        prop_assert_eq!(decode_storage_i128(&encode_storage_i128(value)), value);
    }

    /// The decode is total: every 16-byte sequence is a valid encoding, so a
    /// corrupt column reads as a wrong number and never as a panic.
    #[test]
    fn the_storage_codec_decodes_any_sixteen_bytes(bytes: [u8; 16]) {
        let value = decode_storage_i128(&bytes);
        prop_assert_eq!(encode_storage_i128(value), bytes);
    }

    /// `Cent` round-trips through its own storage form, which is the codec
    /// above narrowed to the active backing.
    #[test]
    fn a_cent_round_trips_through_its_storage_form(value in i64::MIN..=i64::MAX) {
        let cent = Cent::from(value);
        let back = Cent::from_storage_bytes(&cent.to_storage_bytes())
            .expect("a value in range decodes");
        prop_assert_eq!(cent, back);
    }

    /// The canonical hash form round-trips too. It is a different encoding from
    /// the storage form, and a transfer id depends on this one.
    #[test]
    fn a_cent_round_trips_through_its_canonical_form(value in i64::MIN..=i64::MAX) {
        let cent = Cent::from(value);
        let back = Cent::from_canonical_bytes(&cent.to_canonical_bytes())
            .expect("a value in range decodes");
        prop_assert_eq!(cent, back);
    }

    /// Addition either answers exactly or refuses. It never wraps, which is what
    /// makes a conservation fold trustworthy.
    #[test]
    fn addition_is_exact_or_refused(a in i64::MIN/2..=i64::MAX/2, b in i64::MIN/2..=i64::MAX/2) {
        let sum = Cent::from(a).checked_add(Cent::from(b)).expect("half range cannot overflow");
        prop_assert_eq!(sum.minor_units(), a as i128 + b as i128);
    }

    /// A sum over a set equals the fold of the same set one addition at a time.
    /// `checked_sum` is what the balance guard and the conservation check both
    /// call, so the two must not differ.
    #[test]
    fn a_sum_equals_the_fold_of_its_parts(
        values in prop::collection::vec(-1_000_000_000i64..1_000_000_000, 0..64),
    ) {
        let cents: Vec<Cent> = values.iter().copied().map(Cent::from).collect();
        let summed = Cent::checked_sum(cents.iter().copied()).expect("the range cannot overflow");
        let mut folded = Cent::from(0);
        for cent in cents {
            folded = folded.checked_add(cent).expect("the range cannot overflow");
        }
        prop_assert_eq!(summed, folded);
        prop_assert_eq!(summed.minor_units(), values.iter().map(|v| *v as i128).sum::<i128>());
    }

    /// A written amount parses to the value its scale implies, and formats back
    /// to the same string. A caller writes "5.00" and reads it back, so a
    /// mismatch here is a wrong figure on a receipt.
    #[test]
    fn a_decimal_round_trips_at_its_scale(
        units in 0i64..1_000_000_000,
        decimals in 0u8..=8,
    ) {
        let scale = Scale::new(decimals);
        let cent = Cent::from(units);
        let written = scale.format(cent);
        let parsed = scale.parse(&written).expect("a formatted amount parses");
        prop_assert_eq!(cent, parsed, "{} did not round-trip at scale {}", written, decimals);
    }

    /// Ordering survives the storage form, for `Cent` and not only for the raw
    /// integer. This is the claim an index on an amount column uses.
    #[test]
    fn cent_ordering_survives_the_storage_form(
        a in i64::MIN..=i64::MAX,
        b in i64::MIN..=i64::MAX,
    ) {
        let (left, right) = (Cent::from(a), Cent::from(b));
        prop_assert_eq!(
            left.to_storage_bytes().cmp(&right.to_storage_bytes()),
            left.cmp(&right)
        );
    }
}
