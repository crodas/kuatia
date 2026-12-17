//! The transaction a commit runs in, and the sequence that drives it.
//!
//! [`CommitStore`](crate::store::CommitStore) used to take a whole transfer and
//! leave each backend to enforce the guards itself. Both backends then carried
//! the same six phases in the same order, and they had already drifted: one
//! derived the projected balance before the apply and the other read it after.
//! A guard written two times is a guard that can disagree with itself.
//!
//! A backend now opens a transaction and answers small mechanical questions.
//! [`apply_envelope`], [`apply_batch`] and [`apply_transition`] hold the
//! sequence, once, over [`LedgerTx`]. The transaction is still the store's, so a
//! commit is still one `BEGIN..COMMIT` and still all-or-nothing (ADR-0015). What
//! moved is who writes the order, not where the atomicity lives.

use std::collections::HashSet;

use async_trait::async_trait;

use kuatia_types::internals::Cent;
use kuatia_types::{Account, AccountId, AssetId, Posting, PostingId, Receipt, TransferId};

use crate::error::StoreError;
use crate::events::LedgerEvent;
use crate::store::{
    BatchOutcome, CommitOutcome, CommitRejection, CommitRequest, TransferRecord, TransitionOutcome,
    TransitionRejection,
};

/// What a spend took: enough to name the row and the balance it moved.
///
/// The amount is deliberately absent. The sequence needs the key alone, and the
/// claiming delete that reports these rows can name only its own table, so the
/// asset registry is out of reach there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpentPosting {
    /// The posting that was removed from the live index.
    pub id: PostingId,
    /// The account that owned it.
    pub owner: AccountId,
    /// The asset it was denominated in.
    pub asset: AssetId,
}

/// One open store transaction, as the set of mechanical steps a commit needs.
///
/// Every method runs inside the transaction, so a guard the sequence builds on
/// one of these reads is strict and not best-effort. Dropping the handle without
/// [`commit`](Self::commit) rolls the whole transaction back, which is what lets
/// the sequence reject a transfer part way through and leave nothing behind.
///
/// A method is set-oriented wherever the sequence knows the whole set up front,
/// so a backend answers in one round trip rather than one per row.
#[async_trait]
pub trait LedgerTx: Send {
    /// The receipt of an already-committed transfer, which makes a replay
    /// idempotent. `None` means this id is new to the store.
    async fn transfer_receipt(&mut self, id: &TransferId) -> Result<Option<Receipt>, StoreError>;

    /// The head version of one account, under the pessimistic lock that orders
    /// two concurrent writers. `None` means no such account.
    ///
    /// The lock is what makes every later read in this transaction a decision
    /// and not a guess, so the sequence takes it before it writes anything.
    async fn lock_account(&mut self, id: &AccountId) -> Result<Option<Account>, StoreError>;

    /// The same lock over a whole set, answered in `ids` order so the caller can
    /// name the id that is missing.
    ///
    /// A backend that overrides this must take the locks in ascending id order,
    /// which is what keeps two commits over the same accounts from deadlocking.
    /// The default inherits that from the caller's sorted set.
    async fn lock_accounts(
        &mut self,
        ids: &[AccountId],
    ) -> Result<Vec<Option<Account>>, StoreError> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.lock_account(id).await?);
        }
        Ok(out)
    }

    /// Remove `ids` from the live index and return the rows actually removed.
    ///
    /// The returned set is the single-winner claim: an id that is absent from it
    /// was already spent, or a concurrent commit took it. The sequence compares
    /// the two sets rather than trusting a prior read.
    async fn spend_live(&mut self, ids: &[PostingId]) -> Result<Vec<SpentPosting>, StoreError>;

    /// Write `postings` into the immutable record and the live index. A posting
    /// already recorded is left as it is, because the record is append-only.
    async fn create_postings(&mut self, postings: &[Posting]) -> Result<(), StoreError>;

    /// Sum the live postings of one `(account, asset)` inside the transaction.
    ///
    /// Called after the spends and the creates are applied, so it reports the
    /// balance the commit would leave behind.
    async fn live_balance(
        &mut self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Cent, StoreError>;

    /// The same sum over a set of keys, answered in `keys` order. A key with no
    /// live posting is zero and never absent, because the caller reads a bound
    /// against it either way.
    async fn live_balances(
        &mut self,
        keys: &[(AccountId, AssetId)],
    ) -> Result<Vec<Cent>, StoreError> {
        let mut out = Vec::with_capacity(keys.len());
        for (account, asset) in keys {
            out.push(self.live_balance(account, asset).await?);
        }
        Ok(out)
    }

    /// Store the transfer record and index it under the accounts it involves.
    async fn record_transfer(
        &mut self,
        record: &TransferRecord,
        involved: &[AccountId],
    ) -> Result<(), StoreError>;

    /// Append one account version. The caller has already checked the chain, so
    /// this writes and moves the head with no guard of its own.
    async fn append_account_version(&mut self, next: &Account) -> Result<(), StoreError>;

    /// Append one ledger event, deduplicated on its key.
    async fn append_event(&mut self, event: &LedgerEvent) -> Result<(), StoreError>;

    /// Commit the transaction. Anything else, a drop included, rolls it back.
    async fn commit(self: Box<Self>) -> Result<(), StoreError>;
}

/// Apply one validated transfer inside `tx`, without committing it.
///
/// This is the whole commit policy, and the only copy of it. The caller commits
/// the transaction when the outcome is [`CommitOutcome::Committed`] and drops it
/// otherwise, so a rejection applies nothing.
///
/// The order matters. The account locks come before any write, the spend is the
/// claim on the consumed postings, and the balance bounds are read last because
/// only then does the live set hold what the commit would leave.
///
/// # Errors
///
/// A [`StoreError`] is an IO or an invariant fault. A domain rejection is an
/// `Ok(Rejected(..))` value instead, so the caller maps a typed reason rather
/// than a string.
pub async fn apply_envelope(
    tx: &mut dyn LedgerTx,
    req: &CommitRequest<'_>,
) -> Result<CommitOutcome, StoreError> {
    if let Some(receipt) = tx.transfer_receipt(&req.transfer_id).await? {
        return Ok(CommitOutcome::AlreadyCommitted(receipt));
    }

    let mut bounded: Vec<Bounded> = Vec::new();
    for (id, locked) in req
        .involved
        .iter()
        .zip(tx.lock_accounts(req.involved).await?)
    {
        let account = locked
            .ok_or_else(|| StoreError::Internal(format!("commit: account {id:?} missing")))?;
        if account.is_frozen() {
            return Ok(CommitOutcome::Rejected(CommitRejection::AccountFrozen(*id)));
        }
        if account.is_closed() {
            return Ok(CommitOutcome::Rejected(CommitRejection::AccountClosed(*id)));
        }
        let bounds = Bounded {
            account: *id,
            forbids_overdraft: account.forbids_overdraft(),
            forbids_surplus: account.forbids_surplus(),
            must_net_to_zero: account.must_net_to_zero(),
        };
        if bounds.any() {
            bounded.push(bounds);
        }
    }

    // The rows this claim actually took name the accounts and assets whose
    // balance moved, which is cheaper than a second read for the same answer.
    let spent = tx.spend_live(req.consume).await?;
    let mut touched: Vec<(AccountId, AssetId)> = spent
        .iter()
        .map(|p| (p.owner, p.asset))
        .chain(req.create.iter().map(|p| (p.owner, p.asset())))
        .collect();
    touched.sort();
    touched.dedup();

    if spent.len() != req.consume.len() {
        let taken: HashSet<PostingId> = spent.iter().map(|p| p.id).collect();
        if let Some(missing) = req.consume.iter().find(|id| !taken.contains(id)) {
            return Ok(CommitOutcome::Rejected(CommitRejection::DoubleSpend(
                *missing,
            )));
        }
    }

    tx.create_postings(req.create).await?;

    // An account with no bound is not read here, which is the whole reason the
    // loop above kept the flags instead of the account.
    let bounded_keys: Vec<(Bounded, AssetId)> = bounded
        .iter()
        .flat_map(|bounds| {
            touched
                .iter()
                .filter(move |(owner, _)| *owner == bounds.account)
                .map(move |(_, asset)| (*bounds, *asset))
        })
        .collect();
    let keys: Vec<(AccountId, AssetId)> = bounded_keys
        .iter()
        .map(|(bounds, asset)| (bounds.account, *asset))
        .collect();

    for ((bounds, asset), projected) in bounded_keys.iter().zip(tx.live_balances(&keys).await?) {
        if let Some(rejection) = bounds.breached(*asset, projected) {
            return Ok(CommitOutcome::Rejected(rejection));
        }
    }

    tx.record_transfer(&req.record, req.involved).await?;
    tx.append_event(&req.event).await?;

    Ok(CommitOutcome::Committed(req.record.receipt.clone()))
}

/// The balance bounds of one involved account, kept instead of the account so
/// an account with no bound is never read in the aggregate below.
#[derive(Debug, Clone, Copy)]
struct Bounded {
    account: AccountId,
    forbids_overdraft: bool,
    forbids_surplus: bool,
    must_net_to_zero: bool,
}

impl Bounded {
    /// Whether this account bounds its balance at all.
    fn any(&self) -> bool {
        self.forbids_overdraft || self.forbids_surplus || self.must_net_to_zero
    }

    /// The rejection `projected` earns under these bounds, or `None` when it
    /// sits inside every one of them.
    fn breached(&self, asset: AssetId, projected: Cent) -> Option<CommitRejection> {
        let account = self.account;
        if self.forbids_overdraft && projected.is_negative() {
            return Some(CommitRejection::OverdraftExceeded {
                account,
                asset,
                projected,
            });
        }
        if self.forbids_surplus && projected.is_positive() {
            return Some(CommitRejection::SurplusExceeded {
                account,
                asset,
                projected,
            });
        }
        if self.must_net_to_zero && !projected.is_zero() {
            return Some(CommitRejection::NotCleared {
                account,
                asset,
                projected,
            });
        }
        None
    }
}

/// Apply a whole batch of validated transfers inside `tx`, in the order given.
///
/// Order is the whole difference from a loop of single commits. Request `k` runs
/// after request `k-1` has written its rows, so it can consume a posting an
/// earlier request created and the consumed id still names a committed row. The
/// movements of one transfer are simultaneous, and the transfers of a batch are
/// sequential.
///
/// Every guard stays per request. A single balance read at the end of the batch
/// would pass a breach in the middle, and each request is its own journal entry.
///
/// # Errors
///
/// A [`StoreError`] is an IO or an invariant fault. A refused request is an
/// `Ok(Rejected { .. })` value that names its position in the batch.
pub async fn apply_batch(
    tx: &mut dyn LedgerTx,
    reqs: &[CommitRequest<'_>],
) -> Result<BatchOutcome, StoreError> {
    // The replay is decided before anything applies, so a batch that is partly
    // committed is refused rather than half-reached.
    let mut already: Vec<usize> = Vec::new();
    let mut existing: Vec<Receipt> = Vec::new();
    for (index, req) in reqs.iter().enumerate() {
        if let Some(receipt) = tx.transfer_receipt(&req.transfer_id).await? {
            already.push(index);
            existing.push(receipt);
        }
    }
    if !already.is_empty() {
        if already.len() == reqs.len() {
            return Ok(BatchOutcome::AlreadyCommitted(existing));
        }
        return Ok(BatchOutcome::PartialReplay { already });
    }

    // Every account the batch names is locked here, before the first write, in
    // the one order every batch agrees on. Two batches that share an account
    // would otherwise take those locks in the order of their own requests and
    // deadlock against each other.
    let mut involved: Vec<AccountId> = reqs
        .iter()
        .flat_map(|req| req.involved.iter().copied())
        .collect();
    involved.sort();
    involved.dedup();
    tx.lock_accounts(&involved).await?;

    let mut receipts = Vec::with_capacity(reqs.len());
    for (index, req) in reqs.iter().enumerate() {
        match apply_envelope(tx, req).await? {
            CommitOutcome::Committed(receipt) | CommitOutcome::AlreadyCommitted(receipt) => {
                receipts.push(receipt);
            }
            CommitOutcome::Rejected(reason) => {
                return Ok(BatchOutcome::Rejected { index, reason });
            }
        }
    }

    Ok(BatchOutcome::Committed(receipts))
}

/// Apply one account-version transition inside `tx`, without committing it.
///
/// The caller commits unless the outcome is
/// [`TransitionOutcome::Rejected`]. An already-applied transition still commits,
/// because it appends the event that a lost response may have dropped.
///
/// # Errors
///
/// A [`StoreError`] is an IO or an invariant fault, and a refused transition is
/// an `Ok(Rejected(..))` value.
pub async fn apply_transition(
    tx: &mut dyn LedgerTx,
    next: &Account,
    event: &LedgerEvent,
) -> Result<TransitionOutcome, StoreError> {
    let current = tx.lock_account(&next.id).await?.ok_or_else(|| {
        StoreError::Internal(format!("transition: account {:?} missing", next.id))
    })?;

    if current.is_closed() {
        return Ok(TransitionOutcome::Rejected(
            TransitionRejection::AlreadyClosed(next.id),
        ));
    }
    if current.version >= next.version {
        tx.append_event(event).await?;
        return Ok(TransitionOutcome::AlreadyApplied);
    }
    let expected = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Internal("account version overflow".to_string()))?;
    if next.version != expected {
        return Ok(TransitionOutcome::Rejected(
            TransitionRejection::VersionConflict {
                account: next.id,
                expected: next.version,
            },
        ));
    }

    tx.append_account_version(next).await?;
    tx.append_event(event).await?;
    Ok(TransitionOutcome::Applied)
}
