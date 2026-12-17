//! What an envelope moves: the signed change per account, and the gross debit
//! and credit per asset.
//!
//! The two sides of an envelope do not name the two sides of the book. A
//! consumed posting is a deleted credit leg and a change posting is a credit
//! leg with no business counterpart, so `Σ consumed` and `Σ created` are not a
//! trial balance. The gross legs come from the per-account delta instead: an
//! account whose balance falls by 30 took a debit of 30, whichever postings
//! carried it.
//!
//! That is what makes the two figures agree for both kinds of debit account. A
//! floored payer that spends a posting of 100 to pay 30 reports a debit of 30
//! and not of 100, because the change of 70 never left the account.

use std::collections::HashMap;
use std::sync::Arc;

use kuatia_types::{
    AccountId, Amount, AmountError, AssetId, Envelope, Posting, PostingError, Side,
};

/// The gross debit and the gross credit of one asset. Both are magnitudes, so
/// neither is negative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    /// Value that left the accounts this envelope touches.
    pub debit: Amount,
    /// Value that arrived at them.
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
    for posting in consumed {
        add_delta(
            &mut deltas,
            posting.owner,
            &Side::Debit.applied_to(&posting.amount),
        )?;
    }
    for np in envelope.creates() {
        add_delta(&mut deltas, np.owner, &np.signed())?;
    }
    Ok(deltas)
}

/// Fold per-account deltas into the gross debit and credit of each asset.
///
/// A deposit reports 500 against 500 here, where the two sides of its envelope
/// are zero against zero: it consumes nothing, and it creates a debit of 500
/// beside a credit of 500.
pub fn gross_totals(
    deltas: &HashMap<(AccountId, AssetId), Amount>,
) -> Result<HashMap<AssetId, Totals>, PostingError> {
    let mut totals: HashMap<AssetId, Totals> = HashMap::new();
    for ((_, asset), delta) in deltas {
        if delta.is_zero() {
            continue;
        }
        let (side, magnitude) = Side::split(delta)?;
        let entry = totals.entry(*asset).or_insert_with(|| Totals {
            debit: Amount::zero(Arc::clone(delta.asset())),
            credit: Amount::zero(Arc::clone(delta.asset())),
        });
        let slot = match side {
            Side::Debit => &mut entry.debit,
            Side::Credit => &mut entry.credit,
        };
        *slot = slot.checked_add(&magnitude).map_err(PostingError::Amount)?;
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
        Some(sum) => sum.checked_add(signed)?,
        None => signed.clone(),
    };
    deltas.insert(key, running);
    Ok(())
}
