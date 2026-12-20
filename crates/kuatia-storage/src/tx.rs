//! The transaction a commit runs in, and the sequence that drives it.
//!
//! [`CommitStore`](crate::store::CommitStore) used to take a whole transfer
//! and leave each backend to enforce the guards itself. Both backends then
//! carried the same six phases in the same order, and they had already
//! drifted. One derived the projected balance before the apply, and the other
//! read it after. A guard written two times is a guard that can disagree with
//! itself.
//!
//! A backend now opens a transaction and answers small mechanical questions.
//! [`apply_envelope`], [`apply_batch`] and [`apply_transition`] hold the
//! sequence, once, over [`LedgerTx`]. The transaction is still the store's, so
//! a commit is still one `BEGIN..COMMIT` and still all-or-nothing (ADR-0012).
//! What moved is who writes the order, not where the atomicity lives.
//!
//! The projected balance that paragraph describes is gone. A balance bound is
//! a rule about which leg an account may create, so the pure core settles it
//! from the envelope alone. What is left here is the state an envelope cannot
//! carry: the account head, and whether the rows it spends were live.

use std::collections::HashSet;

use async_trait::async_trait;

use kuatia_types::{Account, AccountId, Posting, PostingId, Receipt, TransferId};

use crate::error::StoreError;
use crate::events::LedgerEvent;
use crate::store::{
    BatchOutcome, CommitOutcome, CommitRejection, CommitRequest, TransferRecord, TransitionOutcome,
    TransitionRejection,
};

/// One open store transaction, as the set of mechanical steps a commit needs.
///
/// Every method runs inside the transaction, so a guard the sequence builds on
/// one of these reads is strict and not best-effort. A handle dropped with no
/// [`commit`](Self::commit) rolls the whole transaction back. That is what
/// lets the sequence reject a transfer part way through and leave nothing
/// behind.
///
/// A method is set-oriented wherever the sequence knows the whole set up
/// front. A backend then answers in one round trip, and not one per row.
#[async_trait]
pub trait LedgerTx: Send {
    /// The receipt of an already-committed transfer, which makes a replay
    /// idempotent. `None` means this id is new to the store.
    async fn transfer_receipt(&mut self, id: &TransferId) -> Result<Option<Receipt>, StoreError>;

    /// The head version of each account, under the pessimistic lock that
    /// orders two concurrent writers, answered in `ids` order. A `None` is a
    /// hole where no such account exists, so the caller can name the id that is
    /// missing and guesses at none.
    ///
    /// The lock is what makes every later read in this transaction a decision
    /// and not a guess. The sequence takes it before it writes anything.
    ///
    /// A backend must take the locks in ascending id order, which is what keeps
    /// two commits over the same accounts from deadlocking against each other.
    async fn lock_accounts(
        &mut self,
        ids: &[AccountId],
    ) -> Result<Vec<Option<Account>>, StoreError>;

    /// Remove `ids` from the live index and return the ids actually removed.
    ///
    /// The returned set is the single-winner claim, and it is the whole proof
    /// that an account held what the entry spends. An id absent from it was
    /// already spent, or a concurrent commit took it. The sequence compares the
    /// two sets rather than trusting a prior read.
    async fn spend_live(&mut self, ids: &[PostingId]) -> Result<Vec<PostingId>, StoreError>;

    /// Write `postings` into the immutable record and the live index. A posting
    /// already recorded is left as it is, because the record is append-only.
    async fn create_postings(&mut self, postings: &[Posting]) -> Result<(), StoreError>;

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
/// This is the whole commit policy, and the only copy of it. The caller
/// commits the transaction when the outcome is [`CommitOutcome::Committed`]
/// and drops it otherwise, so a rejection applies nothing.
///
/// The order matters. The account locks come before any write, and the spend
/// is the claim on the consumed postings. No balance is read: a bound is a rule
/// about which leg an account may create, which the pure core decided from the
/// envelope alone, so the claim on those rows is the only state this needs.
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
    }

    let spent = tx.spend_live(req.consume).await?;
    if spent.len() != req.consume.len() {
        let taken: HashSet<PostingId> = spent.into_iter().collect();
        if let Some(missing) = req.consume.iter().find(|id| !taken.contains(id)) {
            return Ok(CommitOutcome::Rejected(CommitRejection::DoubleSpend(
                *missing,
            )));
        }
    }

    tx.create_postings(req.create).await?;
    tx.record_transfer(&req.record, req.involved).await?;
    tx.append_event(&req.event).await?;

    Ok(CommitOutcome::Committed(req.record.receipt.clone()))
}

/// Apply a whole batch of validated transfers inside `tx`, in the order given.
///
/// Order is the whole difference from a loop of single commits. Request `k`
/// runs after request `k-1` wrote its rows, so it can consume a posting an
/// earlier request created. The consumed id still names a committed row. The
/// movements of one transfer are simultaneous, and the transfers of a batch
/// are sequential.
///
/// Every guard stays per request. A single balance read at the end of the
/// batch would pass a breach in the middle, and each request is its own
/// journal entry.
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
/// The caller commits unless the outcome is [`TransitionOutcome::Rejected`].
/// An already-applied transition still commits, because it appends the event
/// that a lost response can drop.
///
/// # Errors
///
/// A [`StoreError`] is an IO or an invariant fault, and a refused transition
/// is an `Ok(Rejected(..))` value.
pub async fn apply_transition(
    tx: &mut dyn LedgerTx,
    next: &Account,
    event: &LedgerEvent,
) -> Result<TransitionOutcome, StoreError> {
    let current = tx
        .lock_accounts(std::slice::from_ref(&next.id))
        .await?
        .remove(0)
        .ok_or_else(|| {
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
