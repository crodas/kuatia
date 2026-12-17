//! Split one amount into exact parts by weight.
//!
//! Formance states a percentage split in Numscript. Here the caller owns the
//! arithmetic, which means the caller owns the remainder rule, and a remainder
//! rule chosen twice is two different answers to the same question. This is
//! that rule, written once (ADR-0043).
//!
//! There is no new transfer verb. `allocate` returns the parts and the caller
//! feeds each one to `TransferBuilder::transfer`, which stays the only verb
//! (ADR-0025).

use std::error::Error;
use std::fmt;

use kuatia_types::Amount;
use kuatia_types::internals::{self, Cent};

/// Why an amount could not be split.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AllocateError {
    /// No party to allocate to. An empty split has no answer, and zero parts
    /// would silently destroy the whole amount.
    NoParties,
    /// Every weight is zero, so no party has a share and the whole amount would
    /// have nowhere to go.
    NoWeight,
    /// The amount is below zero. A split distributes value, and a negative
    /// share is a claim against a party rather than a payment to one.
    NegativeTotal,
    /// The weighted arithmetic left the range of the money backing.
    Overflow,
}

impl fmt::Display for AllocateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoParties => write!(f, "an allocation needs at least one party"),
            Self::NoWeight => write!(f, "an allocation needs at least one non-zero weight"),
            Self::NegativeTotal => write!(f, "an allocation needs an amount at or above zero"),
            Self::Overflow => write!(f, "monetary amount overflow"),
        }
    }
}

impl Error for AllocateError {}

/// Split `total` into one part per weight, so the parts sum to `total` exactly.
///
/// The rule is largest remainder. Each party takes the floor of its share, and
/// the minor units left over go one each to the parties with the largest
/// fractional share, ties broken by position. The rule is stated here because
/// any rule leaves a remainder, and a caller that picks its own picks a
/// different one each time.
///
/// A dropped fraction is compared as its numerator over the one shared
/// denominator, so the comparison needs no division and rounds nothing away.
///
/// # Errors
///
/// [`AllocateError::NoParties`] on an empty weight list, and
/// [`AllocateError::NoWeight`] when every weight is zero. Both would otherwise
/// destroy the amount rather than distribute it.
pub fn allocate(total: &Amount, weights: &[u64]) -> Result<Vec<Amount>, AllocateError> {
    if weights.is_empty() {
        return Err(AllocateError::NoParties);
    }
    let value = total.minor_units();
    if value < 0 {
        return Err(AllocateError::NegativeTotal);
    }

    let sum: u128 = weights.iter().map(|w| u128::from(*w)).sum();
    if sum == 0 {
        return Err(AllocateError::NoWeight);
    }
    let sum = i128::try_from(sum).map_err(|_| AllocateError::Overflow)?;

    let mut parts: Vec<i128> = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(i128, usize)> = Vec::with_capacity(weights.len());
    for (index, weight) in weights.iter().enumerate() {
        let scaled = value
            .checked_mul(i128::from(*weight))
            .ok_or(AllocateError::Overflow)?;
        parts.push(scaled / sum);
        remainders.push((scaled % sum, index));
    }

    let given: i128 = parts
        .iter()
        .try_fold(0i128, |acc, p| acc.checked_add(*p))
        .ok_or(AllocateError::Overflow)?;
    let mut left = value.checked_sub(given).ok_or(AllocateError::Overflow)?;

    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, index) in remainders {
        if left == 0 {
            break;
        }
        parts[index] += 1;
        left -= 1;
    }

    let asset = total.asset().clone();
    parts
        .into_iter()
        .map(|p| {
            Cent::try_from(p)
                .map(|value| internals::amount(asset.clone(), value))
                .map_err(|_| AllocateError::Overflow)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::{Asset, AssetId};
    use std::sync::Arc;

    fn usd() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
    }

    fn money(value: i64) -> Amount {
        Amount::from((value, usd()))
    }

    fn units(parts: &[Amount]) -> Vec<i128> {
        parts.iter().map(|p| p.minor_units()).collect()
    }

    #[test]
    fn an_even_split_divides_evenly() {
        let parts = allocate(&money(300), &[1, 1, 1]).expect("splits");
        assert_eq!(units(&parts), vec![100, 100, 100]);
    }

    /// The case the rule exists for. One hundred into three leaves one minor
    /// unit, and it must land somewhere rather than vanish.
    #[test]
    fn a_remainder_goes_to_the_largest_fractional_share() {
        let parts = allocate(&money(100), &[1, 1, 1]).expect("splits");
        assert_eq!(units(&parts), vec![34, 33, 33]);
        assert_eq!(units(&parts).iter().sum::<i128>(), 100);
    }

    #[test]
    fn a_weighted_split_follows_its_weights() {
        let parts = allocate(&money(1000), &[70, 20, 10]).expect("splits");
        assert_eq!(units(&parts), vec![700, 200, 100]);
    }

    /// Two parties tie on the fraction they dropped, so position decides. The
    /// rule has to be total, or the same input gives two answers.
    #[test]
    fn a_tie_is_broken_by_position() {
        let parts = allocate(&money(10), &[1, 1, 1, 1]).expect("splits");
        assert_eq!(units(&parts), vec![3, 3, 2, 2]);
    }

    #[test]
    fn a_zero_weight_receives_nothing() {
        let parts = allocate(&money(100), &[1, 0, 1]).expect("splits");
        assert_eq!(units(&parts), vec![50, 0, 50]);
    }

    #[test]
    fn one_party_receives_everything() {
        let parts = allocate(&money(101), &[7]).expect("splits");
        assert_eq!(units(&parts), vec![101]);
    }

    /// Fewer minor units than parties. Some parties get nothing, and the total
    /// is still exact.
    #[test]
    fn an_amount_smaller_than_the_party_count_still_conserves() {
        let parts = allocate(&money(2), &[1, 1, 1, 1, 1]).expect("splits");
        assert_eq!(units(&parts).iter().sum::<i128>(), 2);
        assert_eq!(units(&parts), vec![1, 1, 0, 0, 0]);
    }

    #[test]
    fn zero_splits_into_nothing_each() {
        let parts = allocate(&money(0), &[3, 1]).expect("splits");
        assert_eq!(units(&parts), vec![0, 0]);
    }

    #[test]
    fn an_empty_weight_list_is_refused() {
        assert_eq!(allocate(&money(100), &[]), Err(AllocateError::NoParties));
    }

    #[test]
    fn a_weight_list_of_zeroes_is_refused() {
        assert_eq!(allocate(&money(100), &[0, 0]), Err(AllocateError::NoWeight));
    }

    #[test]
    fn a_negative_total_is_refused() {
        assert_eq!(
            allocate(&money(-100), &[1, 1]),
            Err(AllocateError::NegativeTotal)
        );
    }

    #[test]
    fn every_part_carries_the_asset_of_the_total() {
        let total = money(100);
        for part in allocate(&total, &[1, 1]).expect("splits") {
            assert_eq!(part.asset_id(), total.asset_id());
        }
    }
}
