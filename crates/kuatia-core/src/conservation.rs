//! Whether an envelope creates or destroys value, in two steps per asset.
//!
//! Both the commit path and the audit walk ask this question, so both reach it
//! here. One body means the two cannot answer it differently, and the audit walk
//! gains the asset-mismatch defence its own fold never had.
//!
//! The two sides of an envelope do not name the two sides of the book, so this
//! is not a trial balance. See [`totals`](crate::totals) for the gross pair.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::sync::Arc;

use kuatia_types::internals::{self, Cent};
use kuatia_types::{Amount, AmountError, Asset, AssetId, Direction, Envelope, Posting, PostingId};

/// One asset whose two sides do not agree.
///
/// Both figures are directed amounts, so a reader never applies a convention to
/// see which way each points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConservationBreak {
    /// The asset whose two sides disagree.
    pub asset: AssetId,
    /// What the consumed postings of this asset come to.
    pub consumed: Amount,
    /// What the created postings come to, after step 1 cancels the pairs that
    /// offset each other.
    pub created: Amount,
}

/// Why the two sides could not be compared at all, which is not a finding about
/// the value they hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConservationError {
    /// Postings the envelope consumes were not supplied, so one side has no
    /// sum. Reported instead of folded, because an absent posting is its own
    /// finding and a violation on top of it would be invented.
    ConsumedPostingsMissing(Vec<PostingId>),
    /// Two assets met in one bucket, or a magnitude left the range the money
    /// backing holds.
    Amount(AmountError),
}

impl fmt::Display for ConservationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConsumedPostingsMissing(ids) => {
                write!(f, "{} consumed postings were not supplied", ids.len())
            }
            Self::Amount(e) => write!(f, "conservation fold: {e}"),
        }
    }
}

impl Error for ConservationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Amount(e) => Some(e),
            Self::ConsumedPostingsMissing(_) => None,
        }
    }
}

impl From<AmountError> for ConservationError {
    fn from(e: AmountError) -> Self {
        Self::Amount(e)
    }
}

/// The legs of one asset, kept as magnitudes beside the handle they were read
/// from.
///
/// The handle is captured as each leg arrives rather than taken from what step
/// 1 leaves, because a funding entry cancels down to nothing and its asset must
/// still have a zero to compare.
struct Legs {
    asset: Arc<Asset>,
    debits: Vec<Cent>,
    credits: Vec<Cent>,
}

impl Legs {
    fn new(asset: Arc<Asset>) -> Self {
        Self {
            asset,
            debits: Vec::new(),
            credits: Vec::new(),
        }
    }

    fn push(&mut self, amount: &Amount) {
        let magnitude = internals::magnitude(amount);
        match amount.direction() {
            Direction::Debit => self.debits.push(magnitude),
            Direction::Credit => self.credits.push(magnitude),
        }
    }

    /// Step 1: drop every created debit that an equal created credit offsets.
    ///
    /// A funding entry mints a debit beside the credit it pays for, and this is
    /// where that pair goes. The net does not move, because a cancelled pair
    /// contributes nothing to it either way.
    fn cancel_matched_pairs(&mut self) {
        self.debits.sort_unstable();
        self.credits.sort_unstable();

        let (mut debits, mut credits) = (Vec::new(), Vec::new());
        let (mut d, mut c) = (0, 0);
        while d < self.debits.len() && c < self.credits.len() {
            match self.debits[d].cmp(&self.credits[c]) {
                Ordering::Less => {
                    debits.push(self.debits[d]);
                    d += 1;
                }
                Ordering::Greater => {
                    credits.push(self.credits[c]);
                    c += 1;
                }
                Ordering::Equal => {
                    d += 1;
                    c += 1;
                }
            }
        }
        debits.extend_from_slice(&self.debits[d..]);
        credits.extend_from_slice(&self.credits[c..]);
        self.debits = debits;
        self.credits = credits;
    }

    /// Step 2 for one side: what the legs left here come to, as one directed
    /// amount.
    fn net(&self) -> Result<Amount, AmountError> {
        let debits = self
            .debits
            .iter()
            .map(|m| internals::directed(Arc::clone(&self.asset), Direction::Debit, *m));
        let credits = self
            .credits
            .iter()
            .map(|m| internals::directed(Arc::clone(&self.asset), Direction::Credit, *m));
        Amount::checked_net_sum(Arc::clone(&self.asset), debits.chain(credits))
    }
}

/// Check that an envelope conserves value in every asset it touches.
///
/// `consumed` must hold every posting `envelope.consumes()` names, the contract
/// [`required_state`](crate::validate::required_state) tells the loader to
/// fetch.
///
/// Each asset is settled in two steps. Step 1 cancels the created legs that
/// offset each other, so a funding entry's minted pair is gone before anything
/// is summed. Step 2 sums both sides and compares them as amounts, which
/// carries the asset and the direction into the comparison rather than
/// discarding both for a bare integer.
///
/// The fold combines amounts and not integers, so the per-asset key is a second
/// line of defence rather than the only one: a key that lost its asset leg
/// fails here instead of quietly netting one asset against another.
///
/// Assets come back in id order, so a report of several is deterministic.
///
/// A compaction passes this like any other entry: it consumes a live set and
/// creates their net, so the two sides agree. It is balance neutral by
/// construction and needs no exemption.
pub fn check(
    envelope: &Envelope,
    consumed: &[Posting],
) -> Result<Vec<ConservationBreak>, ConservationError> {
    let by_id: BTreeMap<PostingId, &Posting> = consumed.iter().map(|p| (p.id, p)).collect();

    let missing: Vec<PostingId> = envelope
        .consumes()
        .iter()
        .filter(|id| !by_id.contains_key(id))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(ConservationError::ConsumedPostingsMissing(missing));
    }

    let mut consumed_legs: BTreeMap<AssetId, Legs> = BTreeMap::new();
    for id in envelope.consumes() {
        let amount = &by_id[id].amount;
        consumed_legs
            .entry(amount.asset_id())
            .or_insert_with(|| Legs::new(Arc::clone(amount.asset())))
            .push(amount);
    }

    let mut created_legs: BTreeMap<AssetId, Legs> = BTreeMap::new();
    for new in envelope.creates() {
        let amount = &new.amount;
        created_legs
            .entry(amount.asset_id())
            .or_insert_with(|| Legs::new(Arc::clone(amount.asset())))
            .push(amount);
    }
    for legs in created_legs.values_mut() {
        legs.cancel_matched_pairs();
    }

    let handles: BTreeMap<AssetId, Arc<Asset>> = created_legs
        .iter()
        .chain(consumed_legs.iter())
        .map(|(asset, legs)| (*asset, Arc::clone(&legs.asset)))
        .collect();

    let mut breaks = Vec::new();
    for (asset, handle) in handles {
        let consumed_sum = match consumed_legs.get(&asset) {
            Some(legs) => legs.net()?,
            None => Amount::zero(Arc::clone(&handle)),
        };
        let created_sum = match created_legs.get(&asset) {
            Some(legs) => legs.net()?,
            None => Amount::zero(handle),
        };

        if consumed_sum != created_sum {
            breaks.push(ConservationBreak {
                asset,
                consumed: consumed_sum,
                created: created_sum,
            });
        }
    }
    Ok(breaks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::{AccountId, EnvelopeBuilder, NewPosting, TransferId};

    fn usd() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
    }

    fn eur() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(2), "EUR", "\u{20ac}", 2))
    }

    fn credit(asset: &Arc<Asset>, minor: u32) -> Amount {
        Amount::from((minor, asset))
    }

    fn debit(asset: &Arc<Asset>, minor: u32) -> Amount {
        credit(asset, minor).into_debit()
    }

    fn posting(index: u16, owner: i64, amount: Amount) -> Posting {
        Posting::new(
            PostingId {
                transfer: TransferId([index as u8; 32]),
                index,
            },
            owner,
            amount,
        )
    }

    /// A payment consumes one credit leg and creates two, so nothing cancels
    /// and both sides sum on one side alone.
    #[test]
    fn a_payment_conserves() {
        let spent = posting(0, 1, credit(&usd(), 80));
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![spent.id])
            .creates(vec![
                NewPosting::new(AccountId::new(2), credit(&usd(), 50)),
                NewPosting::new(AccountId::new(1), credit(&usd(), 30)),
            ])
            .build();

        assert_eq!(check(&envelope, &[spent]), Ok(Vec::new()));
    }

    /// A funding entry mints a debit beside the credit it pays for. Step 1
    /// removes that pair, which is what leaves nothing against nothing.
    #[test]
    fn a_funding_entry_cancels_down_to_nothing() {
        let envelope = EnvelopeBuilder::new()
            .creates(vec![
                NewPosting::new(AccountId::new(99), debit(&usd(), 500)),
                NewPosting::new(AccountId::new(1), credit(&usd(), 500)),
            ])
            .build();

        assert_eq!(check(&envelope, &[]), Ok(Vec::new()));
    }

    /// A withdrawal has no matched pair to cancel, so step 2 settles it by
    /// netting each side on its own.
    #[test]
    fn a_withdrawal_conserves_where_nothing_cancels() {
        let spent = posting(0, 1, credit(&usd(), 80));
        let issued = posting(1, 99, debit(&usd(), 1000));
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![spent.id, issued.id])
            .creates(vec![
                NewPosting::new(AccountId::new(99), debit(&usd(), 970)),
                NewPosting::new(AccountId::new(1), credit(&usd(), 50)),
            ])
            .build();

        assert_eq!(check(&envelope, &[spent, issued]), Ok(Vec::new()));
    }

    /// Step 1 drops the pair that offsets and keeps the rest, so the residue is
    /// what step 2 sums.
    #[test]
    fn step_one_cancels_one_pair_and_keeps_the_rest() {
        let spent = posting(0, 1, debit(&usd(), 40));
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![spent.id])
            .creates(vec![
                NewPosting::new(AccountId::new(1), debit(&usd(), 100)),
                NewPosting::new(AccountId::new(2), credit(&usd(), 60)),
                NewPosting::new(AccountId::new(3), credit(&usd(), 40)),
                NewPosting::new(AccountId::new(4), debit(&usd(), 40)),
            ])
            .build();

        assert_eq!(check(&envelope, &[spent]), Ok(Vec::new()));
    }

    /// The break names what each side came to, as a directed amount, so a
    /// reader sees the side without applying a convention.
    #[test]
    fn a_break_reports_both_sides_with_their_direction() {
        let spent = posting(0, 1, credit(&usd(), 100));
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![spent.id])
            .creates(vec![NewPosting::new(
                AccountId::new(2),
                credit(&usd(), 140),
            )])
            .build();

        assert_eq!(
            check(&envelope, &[spent]),
            Ok(vec![ConservationBreak {
                asset: AssetId::new(1),
                consumed: credit(&usd(), 100),
                created: credit(&usd(), 140),
            }])
        );
    }

    /// An asset on one side only is compared against nothing of that asset,
    /// which the handle of its own legs is what builds.
    #[test]
    fn an_asset_on_one_side_only_breaks() {
        let envelope = EnvelopeBuilder::new()
            .creates(vec![NewPosting::new(
                AccountId::new(1),
                credit(&usd(), 100),
            )])
            .build();

        assert_eq!(
            check(&envelope, &[]),
            Ok(vec![ConservationBreak {
                asset: AssetId::new(1),
                consumed: Amount::zero(usd()),
                created: credit(&usd(), 100),
            }])
        );
    }

    /// Several broken assets come back in id order, so one report does not
    /// depend on the iteration order of a hash map.
    #[test]
    fn breaks_come_back_in_asset_order() {
        let envelope = EnvelopeBuilder::new()
            .creates(vec![
                NewPosting::new(AccountId::new(1), credit(&eur(), 7)),
                NewPosting::new(AccountId::new(1), credit(&usd(), 5)),
            ])
            .build();

        let assets: Vec<AssetId> = check(&envelope, &[])
            .unwrap()
            .iter()
            .map(|b| b.asset)
            .collect();
        assert_eq!(assets, vec![AssetId::new(1), AssetId::new(2)]);
    }

    /// Without the posting neither side can be summed, so a violation on top of
    /// it would be a second, invented finding.
    #[test]
    fn a_missing_consumed_posting_stops_the_fold() {
        let id = PostingId {
            transfer: TransferId([0x11; 32]),
            index: 7,
        };
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![id])
            .creates(vec![NewPosting::new(
                AccountId::new(2),
                credit(&usd(), 100),
            )])
            .build();

        assert_eq!(
            check(&envelope, &[]),
            Err(ConservationError::ConsumedPostingsMissing(vec![id]))
        );
    }
}
