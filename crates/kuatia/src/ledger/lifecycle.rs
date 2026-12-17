//! Account lifecycle: create, freeze, unfreeze, close, and the metadata change.
//!
//! Accounts are append-only and versioned: each change appends a new version
//! and edits nothing in place. The store re-checks the version chain and an
//! already-closed account inside its own transaction (ADR-0015). The emptiness
//! test that `close` adds runs before that transaction.
//!
//! Freeze, unfreeze, close and `set_metadata` are the same
//! version-bump-plus-event shape, and they delegate it to
//! [`Ledger::transition`](super::transition). That applies the version and its
//! event as one atomic store write. Each method here supplies only the
//! mutation, the event, and any guard of its own.

use tracing::instrument;

use kuatia_core::{Account, AccountFlags, AccountId, Metadata, PostingFilter};
use kuatia_storage::events::{LedgerEvent, LedgerEventKind};

use super::{Ledger, now_millis};
use crate::error::LedgerError;

impl Ledger {
    /// Create a new account and emit an AccountCreated event.
    ///
    /// [`AccountFlags::CREDIT_NORMAL`] takes no part in the check below. It
    /// declares which side the account normally stands on and bounds nothing,
    /// so it conflicts with either balance constraint and with both at once.
    ///
    /// # Errors
    ///
    /// An account states one rule about its balance, so a second one is
    /// refused rather than created.
    ///
    /// Both balance constraints at once leave an account that can take part in
    /// no transfer at all. The floor forbids a debit leg as well as a negative
    /// balance, and the ceiling forbids a positive balance. So such an account
    /// can hold no posting of either sign.
    ///
    /// [`AccountFlags::BALANCE_MUST_NET_TO_ZERO`] beside either of them is
    /// refused for a different reason. It is redundant and not contradictory.
    /// Each constraint permits a range on one side where the clearing rule
    /// permits one point. So the looser of the two could never reject
    /// anything, and a reader would still take it for a live rule.
    pub async fn create_account(&self, account: Account) -> Result<(), LedgerError> {
        let id = account.id;
        if account.forbids_overdraft() && account.forbids_surplus() {
            return Err(LedgerError::ConflictingBalanceConstraints(id));
        }
        if account.must_net_to_zero() && (account.forbids_overdraft() || account.forbids_surplus())
        {
            return Err(LedgerError::RedundantBalanceConstraint(id));
        }
        if self.store.create_account(account).await? == 0 {
            return Err(LedgerError::AccountAlreadyExists(id));
        }
        self.store
            .append_event(&LedgerEvent {
                seq: 0,
                timestamp: now_millis()?,
                kind: LedgerEventKind::AccountCreated { account_id: id },
            })
            .await?;
        Ok(())
    }

    /// Freeze an account, so every transfer on it fails.
    pub async fn freeze(
        &self,
        id: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<(), LedgerError> {
        self.freeze_of(&id.try_into().map_err(Into::into)?).await
    }

    #[instrument(skip(self), name = "ledger.freeze")]
    async fn freeze_of(&self, id: &AccountId) -> Result<(), LedgerError> {
        self.transition(
            id,
            |account| account.flags |= AccountFlags::FROZEN,
            |account_id, version| LedgerEventKind::AccountFrozen {
                account_id,
                version,
            },
        )
        .await
    }

    /// Unfreeze a previously frozen account.
    pub async fn unfreeze(
        &self,
        id: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<(), LedgerError> {
        self.unfreeze_of(&id.try_into().map_err(Into::into)?).await
    }

    #[instrument(skip(self), name = "ledger.unfreeze")]
    async fn unfreeze_of(&self, id: &AccountId) -> Result<(), LedgerError> {
        self.transition(
            id,
            |account| account.flags.remove(AccountFlags::FROZEN),
            |account_id, version| LedgerEventKind::AccountUnfrozen {
                account_id,
                version,
            },
        )
        .await
    }

    /// Close an account. Must have no live postings.
    pub async fn close(
        &self,
        id: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<(), LedgerError> {
        self.close_of(&id.try_into().map_err(Into::into)?).await
    }

    #[instrument(skip(self), name = "ledger.close")]
    async fn close_of(&self, id: &AccountId) -> Result<(), LedgerError> {
        // Emptiness is close's own guard, checked before the transition so a
        // non-empty account records nothing. A closed account holds no live
        // postings, so this order still surfaces `AccountAlreadyClosed` (from
        // `transition`) for a re-close.
        if self.has_live_postings_of(id).await? {
            return Err(LedgerError::AccountNotEmpty(*id));
        }
        self.transition(
            id,
            |account| {
                account.flags |= AccountFlags::CLOSED;
                account.flags.remove(AccountFlags::FROZEN);
            },
            |account_id, version| LedgerEventKind::AccountClosed {
                account_id,
                version,
            },
        )
        .await
    }

    /// Replace the metadata of an account, as a new version.
    ///
    /// The whole map is replaced and not merged, so a caller that wants to add
    /// one key reads the account first. An account keeps every version, so
    /// [`account_history`](Self::account_history) still returns the map each
    /// earlier version carried.
    ///
    /// The metadata is descriptive and the ledger never reads it, so this
    /// changes no rule and no balance. A frozen account accepts it: a freeze
    /// bars a transfer, and recording why the account was frozen is not one.
    ///
    /// # Errors
    ///
    /// A closed account is refused, because `CLOSED` is terminal.
    ///
    /// A holding account of an inflight transaction is refused as
    /// [`LedgerError::InflightMetadataIsFixed`]. Its metadata carries the leg
    /// table and the deadline of the hold, and the inflight layer reads the
    /// deadline back to decide what has expired. A caller that replaced the map
    /// would move a deadline that the ledger states cannot drift. That guard
    /// runs before the version append, so a refused account records nothing.
    pub async fn set_metadata(
        &self,
        id: impl TryInto<AccountId, Error: Into<LedgerError>>,
        metadata: Metadata,
    ) -> Result<(), LedgerError> {
        self.set_metadata_of(&id.try_into().map_err(Into::into)?, metadata)
            .await
    }

    #[instrument(skip(self, metadata), name = "ledger.set_metadata")]
    async fn set_metadata_of(&self, id: &AccountId, metadata: Metadata) -> Result<(), LedgerError> {
        let current = self
            .store
            .get_account(id)
            .await
            .map_err(|_| LedgerError::AccountNotFound(*id))?;
        if current.flags.contains(AccountFlags::INFLIGHT) {
            return Err(LedgerError::InflightMetadataIsFixed(*id));
        }
        self.transition(
            id,
            move |account| account.metadata = metadata,
            |account_id, version| LedgerEventKind::AccountMetadataChanged {
                account_id,
                version,
            },
        )
        .await
    }

    /// Whether `account` (exact base id and subaccount) holds any unspent
    /// posting. This is the emptiness test [`close`](Self::close) gates on, and
    /// the inflight layer uses it to decide when a drained hold can be closed.
    pub async fn has_live_postings(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<bool, LedgerError> {
        self.has_live_postings_of(&account.try_into().map_err(Into::into)?)
            .await
    }

    #[instrument(skip(self), name = "ledger.has_live_postings")]
    pub(crate) async fn has_live_postings_of(
        &self,
        account: &AccountId,
    ) -> Result<bool, LedgerError> {
        Ok(!self
            .store
            .get_postings_by_account(account.id, Some(account.sub), None, PostingFilter::Live)
            .await?
            .is_empty())
    }
}
