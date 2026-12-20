//! Pure compaction: fold the live postings of one `(account, asset)` into a
//! single posting of their net sum.
//!
//! An account that permits overdraft takes a debit posting every time value
//! crosses the ledger boundary through it. Selection only ever consumes credit
//! postings
//! ([`resolve_envelope`](crate::posting_resolution::resolve_envelope)), so its
//! live set grows and the two signs never cancel. Compaction consumes that set
//! and creates the net. The money is unchanged, so no balance read moves.
//!
//! The async ledger loads the live set and commits; this module decides. Here
//! a test reaches every branch with no store at all.

use std::sync::Arc;

use kuatia_types::{
    Amount, AmountError, BookId, COMPACTION_KEY, Envelope, EnvelopeBuilder, Metadata, NewPosting,
    Posting, PostingId,
};

/// Fold `live` into one envelope that consumes those postings and creates their
/// net sum.
///
/// Every posting must share one owner and one asset, which is how the caller
/// read them. A cross-asset slice fails rather than nets, because the sum
/// refuses to add across assets.
///
/// `limit` caps how many postings one envelope consumes, so a long-neglected
/// account cannot build a transaction without bound. The rows are taken in
/// posting-id order, so repeated calls converge. Returns `None` when there is
/// nothing to gain, which is fewer than two postings to fold. A net of zero
/// creates no posting and leaves an envelope that only consumes.
pub fn plan_compaction(
    live: &[Posting],
    book: BookId,
    limit: usize,
) -> Result<Option<Envelope>, AmountError> {
    let mut ordered: Vec<&Posting> = live.iter().collect();
    ordered.sort_by_key(|p| p.id);
    let fold = &ordered[..ordered.len().min(limit)];
    if fold.len() < 2 {
        return Ok(None);
    }

    let owner = fold[0].owner;
    let asset = fold[0].amount.asset();
    let net = Amount::checked_net_sum(Arc::clone(asset), fold.iter().map(|p| p.amount.clone()))?;

    let consumes: Vec<PostingId> = fold.iter().map(|p| p.id).collect();
    let creates = if net.is_zero() {
        Vec::new()
    } else {
        vec![NewPosting::new(owner, net)]
    };

    Ok(Some(
        EnvelopeBuilder::new()
            .consumes(consumes)
            .creates(creates)
            .book(book)
            .metadata(marker())
            .build(),
    ))
}

/// True when this envelope is a compaction and not a business entry. A reader
/// needs that, because its one created posting is neither change nor an offset
/// position.
pub fn is_compaction(envelope: &Envelope) -> bool {
    envelope.metadata().contains_key(COMPACTION_KEY)
}

fn marker() -> Metadata {
    let mut map = Metadata::new();
    map.insert(COMPACTION_KEY.to_string(), Vec::new());
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::internals;
    use kuatia_types::{AccountId, Asset, AssetId, Direction, TransferId};

    const LIMIT: usize = 512;

    fn money<V>(asset: u32, value: V) -> Amount
    where
        Amount: TryFrom<(V, Arc<Asset>)>,
        <Amount as TryFrom<(V, Arc<Asset>)>>::Error: std::fmt::Debug,
    {
        Amount::try_from((
            value,
            Arc::new(Asset::new(AssetId::new(asset), "TEST", "$", 2)),
        ))
        .expect("a non-negative test amount")
    }

    /// A leg stated the way a fold reads it, with the sign as the direction.
    /// Several fixtures below are about a debit leg, and `-100` reads better
    /// than a magnitude beside a direction. It goes through the integer seam,
    /// because a public conversion refuses a negative.
    fn signed_money(asset: u32, value: i64) -> Amount {
        internals::from_signed(
            Arc::new(Asset::new(AssetId::new(asset), "TEST", "$", 2)),
            internals::Cent::from(value),
        )
    }

    fn posting(index: u16, value: i64) -> Posting {
        Posting::new(
            PostingId {
                transfer: TransferId([index as u8; 32]),
                index,
            },
            AccountId::new(7),
            signed_money(1, value),
        )
    }

    /// The signed net of the one created posting, so the expectations below
    /// stay stated as one number.
    fn net(envelope: &Envelope) -> i128 {
        internals::signed(&envelope.creates()[0].amount).minor_units()
    }

    #[test]
    fn nothing_to_fold() {
        assert!(
            plan_compaction(&[], BookId::default(), LIMIT)
                .unwrap()
                .is_none()
        );
        assert!(
            plan_compaction(&[posting(1, 100)], BookId::default(), LIMIT)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_limit_below_two_folds_nothing() {
        let live = [posting(1, 10), posting(2, 20)];
        assert!(
            plan_compaction(&live, BookId::default(), 1)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn positives_fold_into_one_posting() {
        let live = [posting(1, 10), posting(2, 20), posting(3, 30)];
        let env = plan_compaction(&live, BookId::default(), LIMIT)
            .unwrap()
            .unwrap();
        assert_eq!(env.consumes().len(), 3);
        assert_eq!(env.creates().len(), 1);
        assert_eq!(net(&env), 60);
        assert_eq!(env.creates()[0].owner, AccountId::new(7));
        // A netted posting is a position and not a receipt from one payer.
        assert_eq!(env.creates()[0].payer, None);
    }

    #[test]
    fn debit_legs_fold_into_one_debit_leg() {
        let live = [posting(1, -100), posting(2, -250), posting(3, -40)];
        let env = plan_compaction(&live, BookId::default(), LIMIT)
            .unwrap()
            .unwrap();
        assert_eq!(env.creates()[0].direction(), Direction::Debit);
        assert_eq!(env.creates()[0].amount.minor_units(), 390);
        assert_eq!(net(&env), -390);
    }

    #[test]
    fn a_credit_partly_voids_an_offset() {
        let live = [posting(1, -150), posting(2, 30)];
        let env = plan_compaction(&live, BookId::default(), LIMIT)
            .unwrap()
            .unwrap();
        assert_eq!(net(&env), -120);
    }

    #[test]
    fn a_credit_past_the_offset_leaves_a_positive() {
        let live = [posting(1, -150), posting(2, 200)];
        let env = plan_compaction(&live, BookId::default(), LIMIT)
            .unwrap()
            .unwrap();
        assert_eq!(net(&env), 50);
    }

    #[test]
    fn a_zero_net_creates_no_posting() {
        // An envelope that only consumes is valid, and the account's live set
        // for this asset goes empty, which its zero balance already said.
        let live = [posting(1, -50), posting(2, 50)];
        let env = plan_compaction(&live, BookId::default(), LIMIT)
            .unwrap()
            .unwrap();
        assert_eq!(env.consumes().len(), 2);
        assert!(env.creates().is_empty());
    }

    #[test]
    fn the_limit_bounds_one_envelope_and_the_rows_are_ordered() {
        let live = [posting(3, 3), posting(1, 1), posting(2, 2), posting(4, 4)];
        let env = plan_compaction(&live, BookId::default(), 2)
            .unwrap()
            .unwrap();
        // Posting-id order, not the order the store handed them over, so a
        // second call picks up where this one stopped.
        assert_eq!(env.consumes(), &[live[1].id, live[2].id]);
        assert_eq!(net(&env), 3);
    }

    #[test]
    fn a_cross_asset_slice_fails_instead_of_netting() {
        let mut other = posting(2, 20);
        other.amount = money(2, 20i64);
        let live = [posting(1, 10), other];
        assert!(plan_compaction(&live, BookId::default(), LIMIT).is_err());
    }

    #[test]
    fn a_compaction_is_marked() {
        let live = [posting(1, 10), posting(2, 20)];
        let env = plan_compaction(&live, BookId::default(), LIMIT)
            .unwrap()
            .unwrap();
        assert!(is_compaction(&env));
        assert!(!is_compaction(&Envelope::default()));
    }
}
