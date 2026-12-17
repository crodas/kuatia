//! What a batch of transfers accumulates between its requests.
//!
//! Resolve and validate are read-only and run before the commit transaction, so
//! neither sees the effects of the batch it belongs to. Without an overlay a
//! transfer that funds an account and a later transfer that spends from it
//! cannot be one batch: the spend would resolve against the committed live set,
//! which does not hold the funding posting yet.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use kuatia_types::internals;
use kuatia_types::internals::{Cent, OverflowError};
use kuatia_types::{AccountId, AssetId, Posting, PostingId};

use crate::validate::Plan;

/// Why a fold into a [`BatchOverlay`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOverlayError {
    /// A plan named a consumed posting that neither the caller supplied nor the
    /// batch created. The net change of an account needs the value that the
    /// account spent, and a plan carries ids alone, so this fails rather than
    /// drop the debit and report a balance that is too high.
    ConsumedPostingMissing(PostingId),
    /// Monetary arithmetic overflowed while folding a net change.
    Overflow,
}

impl fmt::Display for BatchOverlayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConsumedPostingMissing(id) => {
                write!(f, "consumed posting not supplied to the overlay: {id:?}")
            }
            Self::Overflow => write!(f, "monetary amount overflow"),
        }
    }
}

impl Error for BatchOverlayError {}

impl From<OverflowError> for BatchOverlayError {
    fn from(_: OverflowError) -> Self {
        Self::Overflow
    }
}

/// The effects of the requests a batch has already planned.
///
/// One instance is folded forward across a batch, so request `k` resolves and
/// validates against the state that requests `0` to `k-1` produce. That is what
/// a caller means by a list, and it is what lets a leg spend what an earlier leg
/// delivered while every consumed posting still names a posting the commit
/// transaction has by then written.
///
/// The maps are ordered rather than hashed because a transfer id is the hash of
/// its envelope. Candidate order decides which postings a selection consumes, so
/// an unordered iteration would make the id depend on the memory layout.
#[derive(Debug, Clone, Default)]
pub struct BatchOverlay {
    created: BTreeMap<PostingId, Posting>,
    consumed: BTreeSet<PostingId>,
    deltas: BTreeMap<(AccountId, AssetId), Cent>,
}

impl BatchOverlay {
    /// An overlay for a batch that has planned nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one planned request in.
    ///
    /// `from_store` holds the postings the loader fetched for this request.
    /// A consumed id absent from it is looked up among the postings the batch
    /// created, which is the funding case this type exists for.
    ///
    /// # Errors
    ///
    /// Fails when a consumed id is in neither place, because the resulting
    /// balance view would overstate what the account holds.
    pub fn absorb(&mut self, plan: &Plan, from_store: &[Posting]) -> Result<(), BatchOverlayError> {
        for posting in &plan.postings_to_create {
            self.fold(posting, Sign::Credit)?;
            self.created.insert(posting.id, posting.clone());
        }

        for id in &plan.postings_to_deactivate {
            let posting = from_store
                .iter()
                .find(|p| p.id == *id)
                .or_else(|| self.created.get(id))
                .ok_or(BatchOverlayError::ConsumedPostingMissing(*id))?
                .clone();
            self.fold(&posting, Sign::Debit)?;
            self.consumed.insert(*id);
        }

        Ok(())
    }

    /// The selection candidates for one `(account, asset)`: what `stored`
    /// holds, less what the batch already spent, plus what the batch already
    /// created and has not spent.
    ///
    /// The stored postings keep their given order and the batch's own follow in
    /// posting-id order, so two runs over the same batch select the same
    /// postings and mint the same transfer id.
    ///
    /// A posting that `stored` already holds is offered once. Both sides can
    /// name it when the store has an earlier request of this batch committed
    /// already, and a candidate that appeared twice could be selected twice.
    pub fn candidates(
        &self,
        account: AccountId,
        asset: AssetId,
        stored: &[Posting],
    ) -> Vec<Posting> {
        let mut out: Vec<Posting> = stored
            .iter()
            .filter(|p| !self.consumed.contains(&p.id))
            .cloned()
            .collect();
        let present: BTreeSet<PostingId> = out.iter().map(|p| p.id).collect();
        out.extend(
            self.created
                .values()
                .filter(|p| p.owner == account && p.asset() == asset)
                .filter(|p| !self.consumed.contains(&p.id) && !present.contains(&p.id))
                .cloned(),
        );
        out
    }

    /// The balance to validate the next request against: what the store reports
    /// plus what the batch has moved so far.
    ///
    /// The stored balance alone would refuse the spend that an earlier request
    /// in the same batch funded, because nothing is committed until the
    /// transaction applies.
    ///
    /// # Errors
    ///
    /// Fails when the sum overflows.
    pub fn balance(
        &self,
        account: AccountId,
        asset: AssetId,
        stored: Cent,
    ) -> Result<Cent, BatchOverlayError> {
        match self.deltas.get(&(account, asset)) {
            Some(delta) => Ok(stored.checked_add(*delta)?),
            None => Ok(stored),
        }
    }

    /// The posting behind a consumed id that the batch itself created.
    ///
    /// The loader cannot fetch it: nothing the batch creates reaches the store
    /// until the transaction applies, so validation gets it from here instead.
    pub fn created(&self, id: &PostingId) -> Option<&Posting> {
        self.created.get(id)
    }

    /// Whether the batch already spent this posting.
    pub fn is_consumed(&self, id: &PostingId) -> bool {
        self.consumed.contains(id)
    }

    fn fold(&mut self, posting: &Posting, sign: Sign) -> Result<(), BatchOverlayError> {
        let value = internals::cent(&posting.amount);
        let signed = match sign {
            Sign::Credit => value,
            Sign::Debit => value.checked_neg()?,
        };
        let key = (posting.owner, posting.asset());
        let running = match self.deltas.remove(&key) {
            Some(sum) => sum.checked_add(signed)?,
            None => signed,
        };
        self.deltas.insert(key, running);
        Ok(())
    }
}

/// Which side of the envelope a posting folds in on.
enum Sign {
    Credit,
    Debit,
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::{Amount, Asset, TransferId};
    use std::sync::Arc;

    fn money(value: i64) -> Amount {
        Amount::from((value, Arc::new(Asset::new(AssetId::new(1), "TEST", "$", 2))))
    }

    fn usd() -> AssetId {
        AssetId::new(1)
    }

    fn pid(transfer: u8, index: u16) -> PostingId {
        PostingId {
            transfer: TransferId([transfer; 32]),
            index,
        }
    }

    fn posting(transfer: u8, index: u16, owner: i64, value: i64) -> Posting {
        Posting::from_signed(pid(transfer, index), AccountId::new(owner), &money(value))
            .expect("a test value fits the backing")
    }

    fn plan(create: Vec<Posting>, deactivate: Vec<PostingId>) -> Plan {
        Plan {
            transfer_id: TransferId([9; 32]),
            postings_to_deactivate: deactivate,
            postings_to_create: create,
        }
    }

    #[test]
    fn a_created_posting_becomes_a_candidate() {
        let mut overlay = BatchOverlay::new();
        let funded = posting(1, 0, 7, 100);
        overlay
            .absorb(&plan(vec![funded.clone()], vec![]), &[])
            .unwrap();

        let candidates = overlay.candidates(AccountId::new(7), usd(), &[]);
        assert_eq!(candidates, vec![funded]);
    }

    #[test]
    fn a_consumed_stored_posting_leaves_the_candidate_set() {
        let stored = posting(1, 0, 7, 100);
        let mut overlay = BatchOverlay::new();
        overlay
            .absorb(
                &plan(vec![], vec![stored.id]),
                std::slice::from_ref(&stored),
            )
            .unwrap();

        assert!(overlay.is_consumed(&stored.id));
        assert!(
            overlay
                .candidates(AccountId::new(7), usd(), std::slice::from_ref(&stored))
                .is_empty()
        );
    }

    /// The funding case: request 1 creates a posting and request 2 spends it,
    /// so by the end of the batch it is neither a candidate nor double counted.
    #[test]
    fn a_posting_created_then_consumed_is_spent_and_nets_to_zero() {
        let funded = posting(1, 0, 7, 100);
        let mut overlay = BatchOverlay::new();
        overlay
            .absorb(&plan(vec![funded.clone()], vec![]), &[])
            .unwrap();
        overlay
            .absorb(&plan(vec![posting(2, 0, 8, 100)], vec![funded.id]), &[])
            .unwrap();

        assert!(overlay.is_consumed(&funded.id));
        assert!(overlay.candidates(AccountId::new(7), usd(), &[]).is_empty());
        assert_eq!(
            overlay
                .balance(AccountId::new(7), usd(), Cent::ZERO)
                .unwrap(),
            Cent::ZERO
        );
        assert_eq!(
            overlay
                .balance(AccountId::new(8), usd(), Cent::ZERO)
                .unwrap(),
            internals::cent(&money(100))
        );
    }

    #[test]
    fn the_balance_view_adds_the_batch_delta_to_the_stored_balance() {
        let mut overlay = BatchOverlay::new();
        overlay
            .absorb(&plan(vec![posting(1, 0, 7, 100)], vec![]), &[])
            .unwrap();

        let stored = internals::cent(&money(25));
        assert_eq!(
            overlay.balance(AccountId::new(7), usd(), stored).unwrap(),
            internals::cent(&money(125))
        );
    }

    #[test]
    fn an_untouched_key_reports_the_stored_balance() {
        let overlay = BatchOverlay::new();
        let stored = internals::cent(&money(42));
        assert_eq!(
            overlay.balance(AccountId::new(7), usd(), stored).unwrap(),
            stored
        );
    }

    #[test]
    fn a_consumed_id_from_nowhere_is_an_error() {
        let mut overlay = BatchOverlay::new();
        let missing = pid(3, 0);
        let err = overlay
            .absorb(&plan(vec![], vec![missing]), &[])
            .unwrap_err();

        assert_eq!(err, BatchOverlayError::ConsumedPostingMissing(missing));
    }

    /// The store can already hold a posting an earlier request of this batch
    /// created. Offered twice, it could be selected twice.
    #[test]
    fn a_posting_in_both_the_store_and_the_batch_is_offered_once() {
        let mut overlay = BatchOverlay::new();
        let funded = posting(1, 0, 7, 100);
        overlay
            .absorb(&plan(vec![funded.clone()], vec![]), &[])
            .unwrap();

        let candidates =
            overlay.candidates(AccountId::new(7), usd(), std::slice::from_ref(&funded));
        assert_eq!(candidates, vec![funded]);
    }

    /// Candidate order decides which postings a selection consumes, and that
    /// decides the transfer id, so the batch's own postings must come back in
    /// one fixed order.
    #[test]
    fn candidate_order_is_deterministic() {
        let mut overlay = BatchOverlay::new();
        overlay
            .absorb(
                &plan(
                    vec![
                        posting(1, 2, 7, 30),
                        posting(1, 0, 7, 10),
                        posting(1, 1, 7, 20),
                    ],
                    vec![],
                ),
                &[],
            )
            .unwrap();

        let ids: Vec<PostingId> = overlay
            .candidates(AccountId::new(7), usd(), &[])
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, vec![pid(1, 0), pid(1, 1), pid(1, 2)]);
    }

    #[test]
    fn a_candidate_of_another_account_or_asset_is_not_offered() {
        let mut overlay = BatchOverlay::new();
        overlay
            .absorb(&plan(vec![posting(1, 0, 7, 100)], vec![]), &[])
            .unwrap();

        assert!(overlay.candidates(AccountId::new(8), usd(), &[]).is_empty());
        assert!(
            overlay
                .candidates(AccountId::new(7), AssetId::new(2), &[])
                .is_empty()
        );
    }

    #[test]
    fn a_created_posting_is_retrievable_by_id_for_validation() {
        let mut overlay = BatchOverlay::new();
        let funded = posting(1, 0, 7, 100);
        overlay
            .absorb(&plan(vec![funded.clone()], vec![]), &[])
            .unwrap();

        assert_eq!(overlay.created(&funded.id), Some(&funded));
        assert_eq!(overlay.created(&pid(5, 0)), None);
    }
}
