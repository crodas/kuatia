//! What an envelope moves: the signed change per account, and the gross debit
//! and credit per asset.
//!
//! The two sides of an envelope do not name the two sides of the book. A
//! consumed posting is a deleted credit leg, and a change posting is a credit
//! leg with no business counterpart. So `Σ consumed` and `Σ created` are not a
//! trial balance. The gross legs come from the per-account delta instead: an
//! account whose balance falls by 30 took a debit of 30, whichever postings
//! carried it.
//!
//! That is what makes the two figures agree for both kinds of debit account. A
//! floored payer that spends a posting of 100 to pay 30 reports a debit of 30,
//! and not of 100. The change of 70 never left the account.

use std::collections::HashMap;
use std::sync::Arc;

use kuatia_types::{AccountId, Amount, AmountError, AssetId, Direction, Envelope, Posting};

/// The gross debit and the gross credit of one asset.
///
/// Each field points the way its name says, so the two are opposite and their
/// sum is the net. For an envelope that conserves value that sum is nothing,
/// per asset, because the per-account deltas cancel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    /// Value that left the accounts this envelope touches, as a debit.
    pub debit: Amount,
    /// Value that arrived at them, as a credit.
    pub credit: Amount,
}

/// The signed change each `(account, asset)` takes from this envelope.
///
/// `consumed` must hold every posting `envelope.consumes()` names, which is
/// what [`required_state`](crate::validate::required_state) tells the loader to
/// fetch.
pub fn account_deltas(
    envelope: &Envelope,
    consumed: &[Posting],
) -> Result<HashMap<(AccountId, AssetId), Amount>, AmountError> {
    let mut deltas: HashMap<(AccountId, AssetId), Amount> = HashMap::new();
    // A consumed posting is a deleted leg, so its contribution is the flip of
    // its own direction. Deleting a debit leg raises the balance, which is why
    // this cannot assume the leg was a credit.
    for posting in consumed {
        add_delta(
            &mut deltas,
            posting.owner,
            &posting.amount.clone().reversed(),
        )?;
    }
    for np in envelope.creates() {
        add_delta(&mut deltas, np.owner, &np.amount)?;
    }
    Ok(deltas)
}

/// Fold per-account deltas into the gross debit and credit of each asset.
///
/// A deposit reports 500 against 500 here, where the two sides of its envelope
/// are zero against zero. It consumes nothing, and it creates a debit of 500
/// beside a credit of 500.
pub fn gross_totals(
    deltas: &HashMap<(AccountId, AssetId), Amount>,
) -> Result<HashMap<AssetId, Totals>, AmountError> {
    let mut totals: HashMap<AssetId, Totals> = HashMap::new();
    for ((_, asset), delta) in deltas {
        if delta.is_zero() {
            continue;
        }
        let entry = totals.entry(*asset).or_insert_with(|| Totals {
            debit: Amount::zero(Arc::clone(delta.asset())),
            credit: Amount::zero(Arc::clone(delta.asset())),
        });
        let slot = match delta.direction() {
            Direction::Debit => &mut entry.debit,
            Direction::Credit => &mut entry.credit,
        };
        *slot = slot.checked_add(delta)?;
    }
    Ok(totals)
}

fn add_delta(
    deltas: &mut HashMap<(AccountId, AssetId), Amount>,
    owner: AccountId,
    signed: &Amount,
) -> Result<(), AmountError> {
    let key = (owner, signed.asset_id());
    let running = match deltas.remove(&key) {
        Some(sum) => sum.checked_net(signed)?,
        None => signed.clone(),
    };
    deltas.insert(key, running);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::{Asset, AssetId, EnvelopeBuilder, NewPosting, PostingId, TransferId};

    fn usd() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
    }

    fn money(value: i64) -> Amount {
        Amount::try_from((value, usd())).expect("a non-negative test amount")
    }

    fn posting(index: u16, owner: i64, amount: Amount) -> Posting {
        Posting::new(
            PostingId {
                transfer: TransferId([index as u8; 32]),
                index,
            },
            AccountId::new(owner),
            amount,
        )
    }

    /// A consumed posting is a deleted leg, so deleting a debit leg raises the
    /// balance of its owner. This folded the wrong way before an amount carried
    /// its direction, because the fold assumed every consumed leg was a credit.
    /// A ceiling account absorbing a credit is exactly that envelope.
    #[test]
    fn consuming_a_debit_leg_raises_the_delta() {
        let consumed = vec![posting(1, 99, money(1000).into_debit())];
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![consumed[0].id])
            .creates(vec![NewPosting::new(99, money(800).into_debit())])
            .build();

        let deltas = account_deltas(&envelope, &consumed).expect("folds");
        let delta = &deltas[&(AccountId::new(99), AssetId::new(1))];
        assert_eq!(delta.direction(), Direction::Credit);
        assert_eq!(delta.minor_units(), 200, "-1000 becomes -800");
    }

    /// The two gross totals point opposite ways, so for an envelope that
    /// conserves value they come to nothing. That identity is what makes the
    /// pair readable as a journal entry, and it fails the moment one slot is
    /// filled from the wrong direction.
    #[test]
    fn the_gross_pair_of_a_conserving_envelope_nets_to_nothing() {
        // A funding entry: a debit of 500 beside a credit of 500, consuming
        // nothing. Its envelope sides are zero against zero.
        let envelope = EnvelopeBuilder::new()
            .creates(vec![
                NewPosting::new(99, money(500).into_debit()),
                NewPosting::new(1, money(500)),
            ])
            .build();

        let deltas = account_deltas(&envelope, &[]).expect("folds");
        let gross = gross_totals(&deltas).expect("splits");
        let totals = &gross[&AssetId::new(1)];

        assert_eq!(totals.debit.minor_units(), 500);
        assert_eq!(totals.debit.direction(), Direction::Debit);
        assert_eq!(totals.credit.minor_units(), 500);
        assert_eq!(totals.credit.direction(), Direction::Credit);
        assert!(
            totals
                .debit
                .checked_net(&totals.credit)
                .expect("one asset")
                .is_zero(),
            "the gross pair of a conserving envelope nets to nothing"
        );
    }
}
