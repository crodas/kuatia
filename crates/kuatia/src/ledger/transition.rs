//! One account-version transition, shared by freeze / unfreeze / close and the
//! metadata change.
//!
//! Every change to an account is the same shape. Load the account, and reject
//! it if it is already closed. Then append a new version with the change
//! applied, and the event that goes with it. This module holds that shape once,
//! parameterized by the mutation and the event.
//!
//! The mutation takes the whole account and not its flags alone, because the
//! metadata is a field a caller changes too.
//!
//! The version append and the event append are one atomic store write
//! ([`commit_transition`](kuatia_storage::store::CommitStore::commit_transition)),
//! so a crash cannot leave a version bump with no event. The store re-checks
//! the version chain and a closed account inside the transaction.

use kuatia_core::{Account, AccountId};
use kuatia_storage::events::{LedgerEvent, LedgerEventKind};
use kuatia_storage::store::{TransitionOutcome, TransitionRejection};

use super::{Ledger, now_millis};
use crate::error::LedgerError;

impl Ledger {
    /// Append one new account version with `mutate` applied to it. Then emit
    /// the event `make_event` produces from the account id and the new version.
    /// Both land atomically. Rejects a closed account.
    ///
    /// `mutate` must not touch `id` or `version`. The version is already set to
    /// the next one in the chain when it runs, and the store refuses any other.
    ///
    /// A caller layers any guard of its own, such as the emptiness check of
    /// `close`, before it calls this.
    pub(super) async fn transition(
        &self,
        id: &AccountId,
        mutate: impl FnOnce(&mut Account),
        make_event: impl FnOnce(AccountId, u64) -> LedgerEventKind,
    ) -> Result<(), LedgerError> {
        let current = self
            .store
            .get_account(id)
            .await
            .map_err(|_| LedgerError::AccountNotFound(*id))?;
        if current.is_closed() {
            return Err(LedgerError::AccountAlreadyClosed(*id));
        }

        let mut next = current;
        next.version = next.version.checked_add(1).ok_or(LedgerError::Overflow)?;
        mutate(&mut next);
        let event = LedgerEvent {
            seq: 0,
            timestamp: now_millis()?,
            kind: make_event(*id, next.version),
        };

        match self.store.commit_transition(next, event).await? {
            TransitionOutcome::Applied | TransitionOutcome::AlreadyApplied => Ok(()),
            TransitionOutcome::Rejected(TransitionRejection::AlreadyClosed(account)) => {
                Err(LedgerError::AccountAlreadyClosed(account))
            }
            TransitionOutcome::Rejected(TransitionRejection::VersionConflict {
                account,
                expected,
            }) => Err(LedgerError::AccountVersionConflict { account, expected }),
        }
    }
}
