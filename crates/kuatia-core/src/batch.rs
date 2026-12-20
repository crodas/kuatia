//! What a batch of transfers accumulates between its requests.
//!
//! Resolve and validate are read-only and run before the commit transaction,
//! so neither sees the effects of the batch it belongs to. With no overlay, a
//! transfer that funds an account and a later transfer that spends from it
//! cannot be one batch. The spend would resolve against the committed live
//! set, which does not hold the funding posting yet.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::fmt;
use std::sync::Arc;

use kuatia_types::internals;
use kuatia_types::internals::{Cent, OverflowError};
use kuatia_types::{AccountId, Amount, AssetId, Direction, Posting, PostingId};

use crate::validate::Plan;

/// Why a fold into a [`BatchOverlay`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOverlayError {
    /// A plan named a consumed posting that neither the caller supplied nor
    /// the batch created. The net change of an account needs the value that
    /// the account spent, and a plan carries ids alone. So this fails, and it
    /// never drops the debit and reports a balance that is too high.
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
/// validates against the state that requests `0` to `k-1` produce. That is
/// what a caller means by a list. It is also what lets a leg spend what an
/// earlier leg delivered. Every consumed posting still names a posting the
/// commit transaction wrote first.
///
/// The two candidate maps are ordered rather than hashed because a transfer id
/// is the hash of its envelope. Candidate order decides which postings a
/// selection consumes, so an unordered iteration would make the id depend on
/// the memory layout.
#[derive(Debug, Clone, Default)]
pub struct BatchOverlay {
    created: BTreeMap<PostingId, Posting>,
    consumed: BTreeSet<PostingId>,
    /// The magnitude the batch has already consumed, per account, asset and
    /// side. [`widen`](Self::widen) is what it is for.
    ///
    /// Hashed where the other two are ordered, because nothing iterates it. It
    /// is read by one key at a time, so no transfer id depends on its order.
    spent: HashMap<(AccountId, AssetId, Direction), Cent>,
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
    /// Fails when a consumed id is in neither place, because the candidate set
    /// would then keep offering a posting the batch already spent.
    pub fn absorb(&mut self, plan: &Plan, from_store: &[Posting]) -> Result<(), BatchOverlayError> {
        for posting in &plan.postings_to_create {
            self.created.insert(posting.id, posting.clone());
        }

        for id in &plan.postings_to_deactivate {
            let posting = from_store
                .iter()
                .find(|p| p.id == *id)
                .or_else(|| self.created.get(id))
                .ok_or(BatchOverlayError::ConsumedPostingMissing(*id))?;
            self.consumed.insert(posting.id);
            let key = (posting.owner, posting.asset(), posting.direction());
            let running = match self.spent.get(&key) {
                Some(sum) => sum.checked_add(internals::magnitude(&posting.amount))?,
                None => internals::magnitude(&posting.amount),
            };
            self.spent.insert(key, running);
        }

        Ok(())
    }

    /// `net` plus the magnitude this batch has already consumed on the same
    /// account, asset and side.
    ///
    /// A narrowed store read answers the shortest prefix of the largest legs
    /// that covers what it is asked for, and
    /// [`candidates`](Self::candidates) then drops the legs the batch already
    /// spent. A prefix that covered `net` exactly could lose a leg that way and
    /// leave selection short of a net the account can in fact pay. Asking for
    /// this much instead keeps the prefix long enough: it covers
    /// `net + spent`, the drop takes at most `spent` out of it, and what
    /// remains still covers `net`. The legs the batch created only ever reduce
    /// what the store has to supply.
    pub fn widen(
        &self,
        account: AccountId,
        asset: AssetId,
        take: Direction,
        net: &Amount,
    ) -> Result<Amount, BatchOverlayError> {
        let Some(spent) = self.spent.get(&(account, asset, take)) else {
            return Ok(net.clone().into_direction(take));
        };
        let widened = internals::magnitude(net).checked_add(*spent)?;
        Ok(internals::directed(Arc::clone(net.asset()), take, widened))
    }

    /// The selection candidates for one `(account, asset)`: what `stored`
    /// holds, less what the batch already spent, plus what the batch already
    /// created and has not spent.
    ///
    /// The stored postings keep their given order, and the batch's own follow
    /// in posting-id order. So two runs over the same batch select the same
    /// postings and mint the same transfer id.
    ///
    /// A posting that `stored` already holds is offered once. Both sides can
    /// name it when the store already has an earlier request of this batch
    /// committed. A candidate that appeared twice could be selected twice.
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::{Amount, Asset, TransferId};
    use std::sync::Arc;

    fn money(value: i64) -> Amount {
        Amount::try_from((value, Arc::new(Asset::new(AssetId::new(1), "TEST", "$", 2))))
            .expect("a non-negative test amount")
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
        Posting::new(pid(transfer, index), AccountId::new(owner), money(value))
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

    /// The funding case. Request 1 creates a posting and request 2 spends it,
    /// so at the end of the batch it is neither a candidate nor double
    /// counted.
    #[test]
    fn a_posting_created_then_consumed_leaves_the_candidate_set() {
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
    }

    /// A narrowed read asks for the net plus what the batch already spent, so
    /// the prefix stays long enough to survive `candidates` dropping a leg.
    #[test]
    fn widen_adds_what_the_batch_spent_on_that_side() {
        let stored = posting(1, 0, 7, 100);
        let mut overlay = BatchOverlay::new();
        overlay
            .absorb(
                &plan(vec![], vec![stored.id]),
                std::slice::from_ref(&stored),
            )
            .unwrap();

        let net = money(60);
        let widened = overlay
            .widen(AccountId::new(7), usd(), Direction::Credit, &net)
            .unwrap();
        assert_eq!(widened.minor_units(), 160);
        assert_eq!(widened.direction(), Direction::Credit);

        // The other side, the other account and the other asset each spent
        // nothing, so each asks for the net alone.
        for (account, asset, take) in [
            (AccountId::new(7), usd(), Direction::Debit),
            (AccountId::new(8), usd(), Direction::Credit),
            (AccountId::new(7), AssetId::new(2), Direction::Credit),
        ] {
            let untouched = overlay.widen(account, asset, take, &net).unwrap();
            assert_eq!(untouched.minor_units(), 60);
            assert_eq!(untouched.direction(), take);
        }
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
    /// decides the transfer id. So the batch's own postings must come back in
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
