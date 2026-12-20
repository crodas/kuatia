//! Inflight holds: authorize funds now, confirm (fully or partially) or void
//! later.
//!
//! An inflight transaction is an ordinary trade, and the ledger rewrites every
//! destination of it to a per-destination holding subaccount. That subaccount
//! carries [`AccountFlags::INFLIGHT`], it forbids overdraft, and its key comes
//! from the trade. A commit of the rewritten transfer parks the funds. Confirm
//! and void are ordinary commits that move the balance of a hold to its
//! destination, or back to its funder.
//!
//! Nothing new is stored. The metadata of the authorize transfer carries the
//! leg table, and every artifact is tagged with a CBOR-encoded `InflightMeta`
//! entry. So a reader takes the lifecycle from recorded fields and infers
//! nothing.
//!
//! See `doc/adr/0008-inflight-holds-via-holding-accounts.md`.

use kuatia_core::{
    Account, AccountFlags, AccountId, Amount, AssetId, BookId, InsufficientFunds, Receipt,
    SUB_BITS, Transfer, TransferBuilder, TransferId, hash::double_sha256,
};
use kuatia_storage::store::TransferRecord;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tracing::instrument;

use crate::error::LedgerError;
use crate::ledger::Ledger;

mod projection;
use projection::{
    FunderPayout, InflightMeta, K_INFLIGHT, StatusInput, derive_status, distribute_to_funders,
    encode_meta, group_holds, meta_map, read_meta,
};

/// One leg of an inflight transaction: an amount of an asset that `funder`
/// funded, that sits in `hold`, and that `destination` is to receive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InflightLeg {
    /// Account the funds settle to on confirm.
    pub destination: AccountId,
    /// The per-destination holding account that holds the funds.
    pub hold: AccountId,
    /// Account that funded this leg (the funds return here on void).
    pub funder: AccountId,
    /// What this leg holds, with the asset it is in.
    pub amount: Amount,
}

/// Result of [`Ledger::authorize`].
#[derive(Debug, Clone)]
pub struct Authorization {
    /// Handle for the inflight transaction: the authorize transfer's id.
    pub inflight: TransferId,
    /// The legs, one per original movement.
    pub legs: Vec<InflightLeg>,
}

impl Authorization {
    /// Receipt of the authorize commit.
    pub fn receipt(&self) -> Receipt {
        Receipt {
            transfer_id: self.inflight,
        }
    }
}

/// Lifecycle state of an inflight transaction, derived from the balances and
/// the settling transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InflightState {
    /// Nothing settled yet, and the full authorized amount is still held.
    Held,
    /// Some funds settled, some still held.
    PartiallyConfirmed,
    /// Fully settled to destinations.
    Confirmed,
    /// Fully returned to funders.
    Voided,
    /// Fully settled, but a mix of confirmed and voided legs.
    Mixed,
}

/// Per-(destination, asset) status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InflightLegStatus {
    /// Destination account.
    pub destination: AccountId,
    /// Holding account.
    pub hold: AccountId,
    /// Originally authorized.
    pub authorized: Amount,
    /// Confirmed to the destination so far.
    pub confirmed: Amount,
    /// Returned to funders so far.
    pub voided: Amount,
    /// Still held (`= authorized - confirmed - voided`).
    pub held: Amount,
}

/// Derived status of an inflight transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InflightStatus {
    /// The inflight handle.
    pub inflight: TransferId,
    /// One entry per (destination, asset).
    pub legs: Vec<InflightLegStatus>,
    /// Overall state.
    pub state: InflightState,
}

/// Whether a settle delivers to the destination or returns to a funder.
#[derive(Clone, Copy)]
enum SettleRole {
    Confirm,
    Void,
}

/// One leg of a settlement, before it becomes a transfer. `destination` is the
/// leg the settlement belongs to, which the recorded metadata needs, and it is
/// not always where the value goes: a void returns value to a funder and still
/// names the destination of the leg.
struct Settlement {
    hold: AccountId,
    target: AccountId,
    destination: AccountId,
    amount: Amount,
}

impl Ledger {
    // -----------------------------------------------------------------------
    // Authorize
    // -----------------------------------------------------------------------

    /// Authorize a trade and settle nothing. The destination of each movement
    /// is rewritten to a fresh per-destination holding account, and the
    /// rewritten transfer is committed, which parks the funds. Returns a handle
    /// for [`confirm_all`](Self::confirm_all), [`confirm`](Self::confirm) and
    /// [`void`](Self::void).
    ///
    /// Every movement must move between two distinct accounts. All the holds
    /// share a subaccount derived from the trade. So a second authorize of the
    /// identical trade is rejected, because its holds are already there.
    /// Different trades to the same destination run at once, under distinct
    /// subaccounts.
    pub async fn authorize(&self, transfer: Transfer) -> Result<Authorization, LedgerError> {
        self.authorize_inner(transfer, None).await
    }

    /// Authorize with an expiry, which is a commit instant in unix
    /// milliseconds. After it, [`expire_due`](Self::expire_due) can sweep the
    /// holds back to their funders.
    ///
    /// The expiry is a permission to sweep, and not a schedule. Nothing in the
    /// ledger runs a timer, for the same reason the balance cache does not
    /// (ADR-0011). A caller decides when to sweep, and an expired hold keeps
    /// its funds parked until something asks.
    pub async fn authorize_until(
        &self,
        transfer: Transfer,
        expires_at: i64,
    ) -> Result<Authorization, LedgerError> {
        self.authorize_inner(transfer, Some(expires_at)).await
    }

    async fn authorize_inner(
        &self,
        transfer: Transfer,
        expires_at: Option<i64>,
    ) -> Result<Authorization, LedgerError> {
        // All holds of this inflight share one subaccount, derived from the
        // submitted trade so it is stable and known before the holds are created
        // (the authorize transfer's own id cannot be used: it is a hash of the
        // envelope that pays into the holds).
        let sub = inflight_subaccount(&transfer);

        // One holding subaccount per distinct destination: (destination, sub).
        let mut dest_to_hold: BTreeMap<AccountId, AccountId> = BTreeMap::new();
        for m in &transfer.movements {
            if m.from == m.to {
                return Err(LedgerError::InflightSelfMovement(m.from));
            }
            dest_to_hold
                .entry(m.to)
                .or_insert_with(|| AccountId::with_sub(m.to.id, sub));
        }

        // Create the holds. An existing (destination, sub) entity means this exact
        // trade is already inflight, so different trades (different subs) can hold
        // against the same destination at once.
        for (dest, hold) in &dest_to_hold {
            let mut acct = Account::new_ref(*hold);
            // A hold parks funds between authorize and settlement; it forbids
            // overdraft so it can never go negative.
            acct.flags = AccountFlags::INFLIGHT | AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
            acct.book = transfer.book;
            acct.metadata = meta_map(&InflightMeta::Hold {
                destination: *dest,
                expires_at,
            })?;
            match self.create_account(acct).await {
                Ok(()) => {}
                Err(LedgerError::AccountAlreadyExists(_)) => {
                    return Err(LedgerError::InflightAlreadyOpen(*hold));
                }
                Err(e) => return Err(e),
            }
        }

        // Rewrite each movement funder -> hold and record the leg table.
        let mut legs = Vec::with_capacity(transfer.movements.len());
        let mut builder = TransferBuilder::new().book(transfer.book);
        for m in &transfer.movements {
            let hold = dest_to_hold[&m.to];
            legs.push(InflightLeg {
                destination: m.to,
                hold,
                funder: m.from,
                amount: m.amount.clone(),
            });
            builder = builder.transfer(m.from, hold, m.amount.clone());
        }
        let mut md = transfer.metadata.clone();
        md.insert(
            K_INFLIGHT.to_string(),
            encode_meta(&InflightMeta::Authorize { legs: legs.clone() })?,
        );
        let rewritten = builder.metadata(md).build()?;

        let receipt = self.commit(rewritten).await?;
        Ok(Authorization {
            inflight: receipt.transfer_id,
            legs,
        })
    }

    // -----------------------------------------------------------------------
    // Confirm
    // -----------------------------------------------------------------------

    /// Confirm the whole inflight transaction. It sweeps what each hold still
    /// holds to its destination, and closes the drained holds.
    ///
    /// Every sweep settles in one transaction, so a failure on any leg leaves
    /// the whole confirmation unapplied (ADR-0032).
    pub async fn confirm_all(&self, inflight: &TransferId) -> Result<Vec<Receipt>, LedgerError> {
        let (record, legs) = self.load_inflight(inflight).await?;
        let book = record.envelope.book();
        let mut settlements = Vec::new();
        let mut holds = Vec::new();
        for group in group_holds(&legs, *inflight)? {
            for asset in group.assets {
                let bal = self.balance(&group.hold, &asset).await?;
                if !bal.is_zero() {
                    settlements.push(Settlement {
                        hold: group.hold,
                        target: group.destination,
                        destination: group.destination,
                        amount: bal,
                    });
                }
            }
            holds.push(group.hold);
        }
        let receipts = self
            .settle_all(book, *inflight, SettleRole::Confirm, settlements)
            .await?;
        for hold in holds {
            self.close_if_drained(&hold).await?;
        }
        Ok(receipts)
    }

    /// Confirm one or more legs in a single call. Each movement takes the same
    /// shape as [`TransferBuilder::transfer`], where the debit side is the
    /// funder of the leg and the credit side is its destination. Build the
    /// set with `TransferBuilder` and pass the [`Transfer`] it returns. Its
    /// book, user data and metadata are ignored.
    ///
    /// Each movement delivers `amount` of `asset` from the hold of the leg it
    /// names to that destination. `amount` must not exceed the amount still
    /// held. The hold forbids overdraft, which makes over-confirmation
    /// impossible in any case. A hold is closed once it is fully drained.
    ///
    /// Every movement settles in one transaction, so a failure on any one of
    /// them leaves none of them applied (ADR-0032). Two movements that draw the
    /// same hold are checked against what that hold holds once, and not each
    /// against the same figure.
    ///
    /// # Errors
    ///
    /// [`LedgerError::BatchTooLarge`] when the call names more movements than
    /// one transaction takes.
    pub async fn confirm(
        &self,
        inflight: &TransferId,
        confirms: Transfer,
    ) -> Result<Vec<Receipt>, LedgerError> {
        let (record, legs) = self.load_inflight(inflight).await?;
        let book = record.envelope.book();
        let mut settlements = Vec::with_capacity(confirms.movements.len());
        let mut touched: BTreeSet<AccountId> = BTreeSet::new();
        let mut claimed: BTreeMap<(AccountId, AssetId), i128> = BTreeMap::new();
        for m in &confirms.movements {
            let leg = legs
                .iter()
                .find(|l| {
                    l.funder == m.from
                        && l.destination == m.to
                        && l.amount.asset_id() == m.amount.asset_id()
                })
                .ok_or(LedgerError::InflightLegNotFound {
                    destination: m.to,
                    asset: m.amount.asset_id(),
                })?;
            let held = self.balance(&leg.hold, &m.amount.asset_id()).await?;
            let claim = claimed
                .entry((leg.hold, m.amount.asset_id()))
                .or_insert(0i128);
            let wanted = claim
                .checked_add(m.amount.minor_units())
                .ok_or(LedgerError::Overflow)?;
            // `minor_units` is a magnitude, so a direction check has to stand
            // beside it. A hold forbids overdraft and its balance is a credit
            // or nothing, and a debit would mean nothing is available rather
            // than that much of it.
            let available = if held.direction().is_credit() {
                held.minor_units()
            } else {
                0
            };
            if wanted > available {
                return Err(LedgerError::Selection(InsufficientFunds {
                    available: held,
                    requested: m.amount.clone(),
                }));
            }
            *claim = wanted;
            settlements.push(Settlement {
                hold: leg.hold,
                target: m.to,
                destination: m.to,
                amount: m.amount.clone(),
            });
            touched.insert(leg.hold);
        }
        let receipts = self
            .settle_all(book, *inflight, SettleRole::Confirm, settlements)
            .await?;
        for hold in touched {
            self.close_if_drained(&hold).await?;
        }
        Ok(receipts)
    }

    // -----------------------------------------------------------------------
    // Void
    // -----------------------------------------------------------------------

    /// Void the whole inflight transaction. It returns what each hold still
    /// holds to the funders the leg table records, and closes the holds.
    ///
    /// Every return settles in one transaction, so a failure on any funder
    /// leaves the whole void unapplied (ADR-0032).
    pub async fn void(&self, inflight: &TransferId) -> Result<Vec<Receipt>, LedgerError> {
        let (record, legs) = self.load_inflight(inflight).await?;
        let book = record.envelope.book();
        let mut settlements = Vec::new();
        let mut holds = Vec::new();
        for group in group_holds(&legs, *inflight)? {
            for asset in &group.assets {
                // Return each hold's remaining balance to its funders; the pure
                // split owns the leg-order and rounding-leftover rules.
                let remaining = self.balance(&group.hold, asset).await?;
                for FunderPayout { funder, give } in
                    distribute_to_funders(&legs, group.hold, &remaining)?
                {
                    settlements.push(Settlement {
                        hold: group.hold,
                        target: funder,
                        destination: group.destination,
                        amount: give,
                    });
                }
            }
            holds.push(group.hold);
        }
        let receipts = self
            .settle_all(book, *inflight, SettleRole::Void, settlements)
            .await?;
        for hold in holds {
            self.close_if_drained(&hold).await?;
        }
        Ok(receipts)
    }

    // -----------------------------------------------------------------------
    // Status / queries
    // -----------------------------------------------------------------------

    /// Derived status of an inflight transaction. It holds the authorized, the
    /// confirmed, the voided and the still-held amount per leg, plus an overall
    /// state. Every figure comes from the balances and the metadata-tagged
    /// settling transfers.
    pub async fn inflight_status(
        &self,
        inflight: &TransferId,
    ) -> Result<InflightStatus, LedgerError> {
        let (_record, legs) = self.load_inflight(inflight).await?;

        // Load exactly what the projection reads: each hold's settle history and
        // its live per-asset balance. `group_holds` names the holds to fetch;
        // `derive_status` re-derives its own grouping to fold the status.
        let mut hold_history: Vec<(AccountId, Vec<TransferRecord>)> = Vec::new();
        let mut held: BTreeMap<(AccountId, AssetId), Amount> = BTreeMap::new();
        for group in group_holds(&legs, *inflight)? {
            hold_history.push((group.hold, self.history(&group.hold).await?));
            for asset in &group.assets {
                held.insert(
                    (group.hold, *asset),
                    self.balance(&group.hold, asset).await?,
                );
            }
        }

        derive_status(StatusInput {
            inflight: *inflight,
            legs: &legs,
            hold_history: &hold_history,
            held: &held,
        })
    }

    /// List the holding accounts of every currently open inflight (an
    /// `INFLIGHT`-flagged account that is not closed).
    pub async fn list_open_inflights(&self) -> Result<Vec<AccountId>, LedgerError> {
        Ok(self
            .list_accounts()
            .await?
            .into_iter()
            .filter(|a| a.flags.contains(AccountFlags::INFLIGHT) && !a.is_closed())
            .map(|a| a.id)
            .collect())
    }

    // -----------------------------------------------------------------------
    // Expiry
    // -----------------------------------------------------------------------

    /// Void one inflight if its holds have expired by `now`, a commit instant
    /// in unix milliseconds.
    ///
    /// Settles through [`void`](Self::void). So an expiry returns funds by
    /// exactly the route a void of the caller would take. That covers the
    /// partial case: what was confirmed stays, and what is still held goes back
    /// to its funders. Returns no receipt when the inflight has no expiry, has
    /// not reached it, or is already drained. A sweep can therefore call it and
    /// check nothing first.
    #[instrument(skip(self), name = "ledger.expire")]
    pub async fn expire(
        &self,
        inflight: &TransferId,
        now: i64,
    ) -> Result<Vec<Receipt>, LedgerError> {
        let (_, legs) = self.load_inflight(inflight).await?;
        let mut due = false;
        for hold in legs.iter().map(|l| l.hold) {
            if self.hold_expiry(&hold).await?.is_some_and(|at| at <= now) {
                due = true;
                break;
            }
        }
        if !due {
            return Ok(Vec::new());
        }
        self.void(inflight).await
    }

    /// Sweep every open hold whose expiry has passed, void the inflights they
    /// belong to, and report which ones were voided.
    ///
    /// Reads the expiry off the holding accounts, which is why it lives there.
    /// The filter costs one account read per open hold, and it parses no
    /// transfer. Only the holds that are actually due pay for the history read
    /// that finds their inflight.
    #[instrument(skip(self), name = "ledger.expire_due")]
    pub async fn expire_due(&self, now: i64) -> Result<Vec<TransferId>, LedgerError> {
        let mut voided = Vec::new();
        for hold in self.list_open_inflights().await? {
            if !self.hold_expiry(&hold).await?.is_some_and(|at| at <= now) {
                continue;
            }
            let Some(inflight) = self.inflight_of_hold(&hold).await? else {
                continue;
            };
            if voided.contains(&inflight) {
                continue; // another hold of the same inflight already swept it
            }
            self.void(&inflight).await?;
            voided.push(inflight);
        }
        Ok(voided)
    }

    /// The expiry stamped on a holding account, if it has one.
    async fn hold_expiry(&self, hold: &AccountId) -> Result<Option<i64>, LedgerError> {
        let account = self.get_account(hold).await?;
        match read_meta(&account.metadata) {
            Some(InflightMeta::Hold { expires_at, .. }) => Ok(expires_at),
            _ => Ok(None),
        }
    }

    /// The inflight a holding account belongs to, found by the authorize
    /// transfer in its history. The hold is created before that transfer
    /// commits, so its id cannot be stamped on the account. It has to be read
    /// back from the one record that carries the leg table.
    async fn inflight_of_hold(&self, hold: &AccountId) -> Result<Option<TransferId>, LedgerError> {
        for record in self.history(hold).await? {
            if let Some(InflightMeta::Authorize { .. }) = read_meta(record.envelope.metadata()) {
                return Ok(Some(record.receipt.transfer_id));
            }
        }
        Ok(None)
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    /// Load the authorize transfer and decode its leg table.
    async fn load_inflight(
        &self,
        inflight: &TransferId,
    ) -> Result<(TransferRecord, Vec<InflightLeg>), LedgerError> {
        let record = self
            .store()
            .get_transfer(inflight)
            .await?
            .ok_or(LedgerError::InflightNotFound(*inflight))?;
        let legs = match read_meta(record.envelope.metadata()) {
            Some(InflightMeta::Authorize { legs }) => legs,
            _ => return Err(LedgerError::NotInflightTransaction(*inflight)),
        };
        Ok((record, legs))
    }

    /// Commit a `hold -> target` settling transfer, tagged with the inflight
    /// role.
    #[allow(clippy::too_many_arguments)]
    async fn settle_all(
        &self,
        book: BookId,
        inflight: TransferId,
        role: SettleRole,
        settlements: Vec<Settlement>,
    ) -> Result<Vec<Receipt>, LedgerError> {
        if settlements.is_empty() {
            return Ok(Vec::new());
        }
        let mut transfers = Vec::with_capacity(settlements.len());
        for s in settlements {
            let meta = match role {
                SettleRole::Confirm => InflightMeta::Confirm {
                    tx: inflight,
                    destination: s.destination,
                },
                SettleRole::Void => InflightMeta::Void {
                    tx: inflight,
                    destination: s.destination,
                },
            };
            transfers.push(
                TransferBuilder::new()
                    .book(book)
                    .transfer(s.hold, s.target, s.amount)
                    .metadata(meta_map(&meta)?)
                    .build()?,
            );
        }
        self.commit_all(&transfers).await
    }

    /// Close a holding account once no unspent posting is left on it. A no-op
    /// if the account is already closed, or if it still holds funds.
    async fn close_if_drained(&self, hold: &AccountId) -> Result<(), LedgerError> {
        if self.has_live_postings_of(hold).await? {
            return Ok(());
        }
        if !self.get_account(hold).await?.is_closed() {
            self.close(hold).await?;
        }
        Ok(())
    }
}

/// Derive the shared subaccount id for an inflight from the submitted trade.
/// Deterministic, and known before the holds are created, which the id of the
/// authorize transfer is not. The sign bit is masked, so the id is always
/// positive.
fn inflight_subaccount(transfer: &Transfer) -> i64 {
    let mut buf = Vec::new();
    // Serialization of a fixed `Transfer` is deterministic; the encode cannot
    // fail for these types, but on any error fall back to the empty buffer so
    // the result stays deterministic rather than panicking.
    let _ = ciborium::into_writer(transfer, &mut buf);
    let hash = double_sha256(&buf);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash[..8]);
    // Keep only the low SUB_BITS so the hold's subaccount id fits the account
    // code's encodable range (ADR-0009). The result is always positive.
    let mask = (1u64 << SUB_BITS) - 1;
    (u64::from_be_bytes(first) & mask) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_core::{AccountId, Amount, Asset};
    use std::sync::Arc;

    /// An amount of `asset` in minor units. An amount compares by asset id, so
    /// a row built here is equivalent to one read back from the registry.
    fn money<V>(asset: AssetId, value: V) -> Amount
    where
        Amount: TryFrom<(V, Arc<Asset>)>,
        <Amount as TryFrom<(V, Arc<Asset>)>>::Error: std::fmt::Debug,
    {
        Amount::try_from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
            .expect("a non-negative test amount")
    }

    fn pay_trade(amount: i64) -> Transfer {
        TransferBuilder::new()
            .transfer(
                AccountId::new(1),
                AccountId::new(2),
                money(AssetId::new(1), amount),
            )
            .build()
            .unwrap()
    }

    #[test]
    fn inflight_subaccount_is_deterministic_and_trade_specific() {
        let t1 = pay_trade(10);
        // Same trade -> same subaccount, so re-authorizing collides with itself.
        assert_eq!(inflight_subaccount(&t1), inflight_subaccount(&t1));
        // A different trade -> a different subaccount, so it can run concurrently.
        assert_ne!(
            inflight_subaccount(&t1),
            inflight_subaccount(&pay_trade(20))
        );
        // Never the main subaccount.
        assert_ne!(inflight_subaccount(&t1), 0);
    }
}
