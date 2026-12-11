//! Balances: the authoritative live-posting sum, the everyday cached read, and
//! the append-only cache points that keep that read fast (ADR-0012, ADR-0019).
//!
//! One concept, two computation strategies that must agree:
//!
//! - [`balance_exact`](Ledger::balance_exact) is **authoritative**: the sum of
//!   the live (unspent) postings for one `(account, asset)`, always recomputed
//!   from the source of truth. It is what validation reads, what the projector
//!   folds into snapshots, and what reconciliation checks against.
//! - [`balance`](Ledger::balance) is the **everyday read**: the closest cache
//!   point (at or before now) plus the folded tail of transfers committed after
//!   its watermark. [`balance_as_of`](Ledger::balance_as_of) is that same read
//!   bounded above by a past commit instant, which no live-posting sum can
//!   answer because a posting carries no timestamp.
//!
//! The core contract of the module: the sum of every transfer delta of an
//! account equals its live-posting sum. So **`balance` always equals
//! `balance_exact` at rest**. Cache points are a pure optimization that
//! shortens the tail. Correctness never depends on them, and reconciliation
//! derives the authoritative value again to check it against a cache point.
//!
//! Balances are always computed in Rust with checked arithmetic and are never
//! summed across subaccounts (ADR-0012).

use std::collections::HashSet;
use std::sync::Arc;

use tracing::instrument;

use kuatia_core::internals;
use kuatia_core::internals::Cent;
use kuatia_core::{AccountId, Amount, Asset, AssetId, PostingId};
use kuatia_storage::store::{Store, TransferQuery, TransferRecord};

use super::{Ledger, now_millis};
use crate::error::LedgerError;

/// A single subaccount's balance. Balances are always reported per subaccount
/// and never summed across them (ADR-0012).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SubAccountBalance {
    /// The subaccount this balance belongs to.
    pub account: AccountId,
    /// What that subaccount holds, with the asset it is denominated in.
    pub amount: Amount,
}

// ---------------------------------------------------------------------------
// Cache-point internals (ADR-0019): fold committed-transfer deltas onto a
// snapshot. Private to this module; the read/reconcile entry points are on
// `Ledger` below.
// ---------------------------------------------------------------------------

/// Fold the per-`(account, asset)` delta of a set of committed transfers. That
/// delta is `Σ created(+) − Σ consumed(−)`, over the postings `account` owns in
/// `asset`. Also count how many such postings (credits plus debits) were seen.
/// Consumed postings are resolved from the immutable table, because the
/// envelope carries only their ids. All arithmetic is checked, in Rust.
async fn fold_account_delta(
    store: &dyn Store,
    account: &AccountId,
    asset: &AssetId,
    records: &[TransferRecord],
) -> Result<(Cent, u64), LedgerError> {
    let mut delta = Cent::ZERO;
    let mut count: u64 = 0;

    // Created side (credits): the envelope carries owner/asset/value directly.
    for record in records {
        for np in record.envelope.creates() {
            if np.owner == *account && np.asset() == *asset {
                delta = delta.checked_add(internals::cent(&np.amount))?;
                count += 1;
            }
        }
    }

    // Consumed side (debits): gather every consumed id across the window, resolve
    // the postings in one batch, and subtract those owned by this (account, asset).
    let mut consumed_ids: Vec<PostingId> = Vec::new();
    let mut seen: HashSet<PostingId> = HashSet::new();
    for record in records {
        for id in record.envelope.consumes() {
            if seen.insert(*id) {
                consumed_ids.push(*id);
            }
        }
    }
    if !consumed_ids.is_empty() {
        for posting in store.get_postings(&consumed_ids).await? {
            if posting.owner == *account && posting.asset() == *asset {
                delta = delta.checked_sub(internals::cent(&posting.amount))?;
                count += 1;
            }
        }
    }

    Ok((delta, count))
}

/// Load the committed transfers that `account` takes part in, with a commit
/// time in `[from_ts, to_ts)`, where both bounds are optional. Then fold their
/// `(account, asset)` delta and their credit and debit count. `from_ts == None`
/// spans from the first transfer; `to_ts == None` spans to the newest committed
/// one.
async fn fold_tail(
    store: &dyn Store,
    account: &AccountId,
    asset: &AssetId,
    from_ts: Option<i64>,
    to_ts: Option<i64>,
) -> Result<(Cent, u64), LedgerError> {
    let query = TransferQuery {
        account: Some(account.id),
        sub: Some(account.sub),
        from_ts,
        to_ts,
        ..Default::default()
    };
    let records = store.query_transfers(&query).await?.items;
    fold_account_delta(store, account, asset, &records).await
}

/// Append a fresh cache point for `(account, asset)`. It folds the window from
/// the watermark of the closest cache point up to `now − grace` onto that
/// snapshot, then appends the result. It appends only when that window holds at
/// least `min_new` credits and debits. So a hot account under constant reads
/// does not append a near-duplicate row on every read. `min_new == 0` forces an
/// append. Append-only and best effort: a stale or duplicate append is
/// harmless, because a read takes the closest-at-or-before cache point.
///
/// `debounce_ms` is the storage-based single-flight guard. It returns before
/// the fold when the newest cache point already sits within `debounce_ms` below
/// the target watermark. So a hot account read at high QPS does not fan out a
/// full fold per read.
///
/// The guard lives in the shared `balance_projection` rows and not in process
/// memory. So it dedups across every ledger instance, it survives a restart,
/// and it needs no lease, lock or CAS (ADR-0019). `debounce_ms == 0` disables
/// it, and the reconcile path forces an append whatever it is set to.
pub(super) async fn append_cache_point(
    store: &dyn Store,
    grace_ms: i64,
    min_new: u64,
    debounce_ms: i64,
    account: &AccountId,
    asset: Arc<Asset>,
) -> Result<(), LedgerError> {
    let new_watermark = now_millis()?.saturating_sub(grace_ms);
    let closest = store
        .get_closest_balance_projection(account, &asset.id, new_watermark)
        .await?;
    let (snapshot, from_ts) = match closest {
        // Storage-based debounce: a cache point within `debounce_ms` below the
        // target already shortens the tail enough, so skip the fold. This is what
        // collapses a per-read fan-out into at most one fold per debounce window.
        Some(p) if new_watermark.saturating_sub(p.watermark) < debounce_ms => return Ok(()),
        // A cache point already covers this watermark: nothing to add. (Also the
        // debounce == 0 stop, so an exact-or-newer watermark is never duplicated.)
        Some(p) if p.watermark >= new_watermark => return Ok(()),
        Some(p) => (
            internals::cent(&p.balance),
            Some(p.watermark.saturating_add(1)),
        ),
        None => (Cent::ZERO, None),
    };
    let (fold, count) = fold_tail(
        store,
        account,
        &asset.id,
        from_ts,
        Some(new_watermark.saturating_add(1)),
    )
    .await?;
    // Not enough new activity since the closest cache point to earn a new row.
    if count < min_new {
        return Ok(());
    }
    let balance = internals::amount(asset, snapshot.checked_add(fold)?);
    store
        .append_balance_projection(account, balance, new_watermark)
        .await?;
    Ok(())
}

impl Ledger {
    /// The authoritative balance: the sum of the live (unspent) postings for
    /// one `(account, asset)`. It never reads the cached projection, and it
    /// always computes from the source of truth again. So it is what validation
    /// reads, what the projector folds into snapshots, and what reconciliation
    /// checks against.
    ///
    /// Still `O(live postings)`, but the SQL store adds them up inside the
    /// database and sends no row here. Prefer [`balance`](Ledger::balance) for
    /// the everyday read.
    pub async fn balance_exact(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
    ) -> Result<Amount, LedgerError> {
        self.balance_exact_of(&account.try_into().map_err(Into::into)?, &asset.into())
            .await
    }

    #[instrument(skip(self), name = "ledger.balance_exact")]
    async fn balance_exact_of(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Amount, LedgerError> {
        Ok(self.store.live_balance(account, asset).await?)
    }

    /// The everyday balance read for one subaccount and asset (ADR-0019). It is
    /// the closest cache point, at or before now, plus the folded tail of the
    /// transfers committed after its watermark. Always equal to
    /// [`balance_exact`](Ledger::balance_exact) at rest, and faster once a
    /// cache point keeps the tail short.
    ///
    /// With no cache point yet, it returns the authoritative live-posting sum
    /// straight away and folds no history. It then bootstraps a cache point in
    /// the background. Once enough credits and debits accrue since the closest
    /// cache point, it also appends a new one in the background, for a later
    /// read.
    pub async fn balance(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
    ) -> Result<Amount, LedgerError> {
        self.balance_of(&account.try_into().map_err(Into::into)?, &asset.into())
            .await
    }

    #[instrument(skip(self), name = "ledger.balance")]
    async fn balance_of(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Amount, LedgerError> {
        let now = now_millis()?;
        let row = self.asset_by_id(asset).await?;
        let closest = self
            .store
            .get_closest_balance_projection(account, asset, now)
            .await?;
        let value = match closest {
            Some(p) => {
                let (tail, count) = fold_tail(
                    self.store(),
                    account,
                    asset,
                    Some(p.watermark.saturating_add(1)),
                    None,
                )
                .await?;
                if count >= self.projection.snapshot_interval {
                    self.spawn_append(
                        *account,
                        Arc::clone(&row),
                        self.projection.snapshot_interval,
                    );
                }
                internals::cent(&p.balance).checked_add(tail)?
            }
            // No cache point: the authoritative live sum is O(live postings),
            // cheaper than folding the whole history. Bootstrap a cache point in
            // the background, forced past `snapshot_interval`: without a row
            // there is nothing for the storage debounce to key on, so every
            // read here folds the whole history again, and an account that
            // never crosses the interval would do that forever.
            None => {
                let live = internals::cent(&self.store.live_balance(account, asset).await?);
                self.spawn_append(*account, Arc::clone(&row), 0);
                live
            }
        };
        Ok(internals::amount(row, value))
    }

    /// The balance as it stood at `as_of`, a commit instant in unix
    /// milliseconds. It is the closest cache point at or before `as_of`, plus
    /// the tail of the transfers committed after the watermark of that point.
    /// That tail runs up to `as_of` (ADR-0019).
    ///
    /// `as_of` is commit time and never the value date, because the commit
    /// clock watermarks the cache points a read folds against.
    ///
    /// With no cache point at or before `as_of`, this folds the whole history
    /// up to it. It does not take the live-posting sum that
    /// [`balance`](Ledger::balance) falls back on, because a posting carries no
    /// timestamp and that sum is always "now". It also appends no cache point.
    /// The watermark of a new one comes from the current clock, and it would
    /// name a window this read never looked at.
    pub async fn balance_as_of(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
        as_of: i64,
    ) -> Result<Amount, LedgerError> {
        self.balance_as_of_id(
            &account.try_into().map_err(Into::into)?,
            &asset.into(),
            as_of,
        )
        .await
    }

    #[instrument(skip(self), name = "ledger.balance_as_of")]
    async fn balance_as_of_id(
        &self,
        account: &AccountId,
        asset: &AssetId,
        as_of: i64,
    ) -> Result<Amount, LedgerError> {
        let closest = self
            .store
            .get_closest_balance_projection(account, asset, as_of)
            .await?;
        let from_ts = closest.as_ref().map(|p| p.watermark.saturating_add(1));
        let (tail, _) = fold_tail(
            self.store(),
            account,
            asset,
            from_ts,
            Some(as_of.saturating_add(1)),
        )
        .await?;
        let value = match closest {
            Some(p) => internals::cent(&p.balance).checked_add(tail)?,
            None => tail,
        };
        Ok(internals::amount(self.asset_by_id(asset).await?, value))
    }

    /// Report the per-subaccount balances of a base account for one asset.
    ///
    /// One entry per non-closed subaccount, each read through the everyday
    /// cached [`balance`](Ledger::balance), so every balance read takes one
    /// path. `sub == None` spans every subaccount of the base id of `account`;
    /// `Some(s)` restricts to that one. Balances are never summed across
    /// subaccounts (ADR-0012).
    pub async fn balances(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
        sub: Option<i64>,
    ) -> Result<Vec<SubAccountBalance>, LedgerError> {
        self.balances_of(&account.try_into().map_err(Into::into)?, &asset.into(), sub)
            .await
    }

    #[instrument(skip(self), name = "ledger.balances")]
    async fn balances_of(
        &self,
        account: &AccountId,
        asset: &AssetId,
        sub: Option<i64>,
    ) -> Result<Vec<SubAccountBalance>, LedgerError> {
        let mut result = Vec::new();
        for subaccount in self.list_subaccounts_of(account).await? {
            if let Some(s) = sub
                && subaccount.sub != s
            {
                continue;
            }
            let amount = self.balance_of(&subaccount, asset).await?;
            result.push(SubAccountBalance {
                account: subaccount,
                amount,
            });
        }
        Ok(result)
    }

    /// Everything one account holds, one entry per asset it has a live posting
    /// of. Reads the registry for the asset list, so an asset nobody holds does
    /// not appear.
    ///
    /// Goes through the cached [`balance`](Ledger::balance), like
    /// [`balances`](Ledger::balances), so every balance read takes one path.
    /// This one is per registered asset, so the authoritative sum here would
    /// cost one live-set aggregate per asset.
    pub async fn holdings(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<Vec<Amount>, LedgerError> {
        self.holdings_of(&account.try_into().map_err(Into::into)?)
            .await
    }

    #[instrument(skip(self), name = "ledger.holdings")]
    async fn holdings_of(&self, account: &AccountId) -> Result<Vec<Amount>, LedgerError> {
        let mut out = Vec::new();
        for asset in self.list_assets().await? {
            let amount = self.balance_of(account, &asset.id).await?;
            if !amount.is_zero() {
                out.push(amount);
            }
        }
        Ok(out)
    }

    /// List the non-closed subaccounts of a base account.
    ///
    /// This scans every account row and filters in memory, so it pays for the
    /// subaccounts that were created and later closed (ADR-0012).
    pub async fn list_subaccounts(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<Vec<AccountId>, LedgerError> {
        self.list_subaccounts_of(&account.try_into().map_err(Into::into)?)
            .await
    }

    #[instrument(skip(self), name = "ledger.list_subaccounts")]
    async fn list_subaccounts_of(
        &self,
        account: &AccountId,
    ) -> Result<Vec<AccountId>, LedgerError> {
        let base = account.id;
        let mut subs: Vec<AccountId> = self
            .store
            .list_accounts()
            .await?
            .into_iter()
            .filter(|a| a.id.id == base && !a.is_closed())
            .map(|a| a.id)
            .collect();
        subs.sort();
        Ok(subs)
    }

    /// Spawn the best-effort background maintenance of one `(account, asset)`:
    /// a cache point gated on `snapshot_interval` new credits and debits, then
    /// a compaction gated on `compaction_threshold` live postings. It takes a
    /// `Ledger` clone, which is another handle on the same store, so it runs
    /// from a `&self` read.
    ///
    /// `min_new` is the gate the append answers to: the configured interval for
    /// a cache point that already exists, and zero to bootstrap the first one.
    ///
    /// Both halves are disposable work, so a failure is logged and dropped: the
    /// next read tries again, and neither the balance nor the live set is wrong
    /// in the meantime.
    ///
    /// A redundant spawn is cheap, and nothing suppresses it here. The
    /// storage-based debounce inside [`append_cache_point`] returns before the
    /// fold when a recent cache point is already there. It keys on the newest
    /// shared cache-point row, with `debounce_ms == grace`. So a hot account
    /// read at high QPS does at most one fold per grace window. That is
    /// coordinated across every instance, and not in the memory of this
    /// process.
    fn spawn_append(&self, account: AccountId, asset: Arc<Asset>, min_new: u64) {
        let ledger = self.clone();
        let grace = self.projection.grace_ms;
        tokio::spawn(async move {
            let id = asset.id;
            if let Err(err) = append_cache_point(
                ledger.store(),
                grace,
                min_new,
                grace,
                &account,
                Arc::clone(&asset),
            )
            .await
            {
                // Best effort: a failed append only lengthens a later read's tail.
                // Log it so a projection that silently stops advancing is visible.
                tracing::warn!(?account, asset = ?id, error = %err, "balance projection append failed");
            }
            // Compaction rides the same trigger, so the hot read path gains no
            // work and the count below runs once per grace window at most
            // (ADR-0032).
            if let Err(err) = ledger.compact_if_fragmented(&account, &id).await {
                tracing::warn!(?account, asset = ?id, error = %err, "posting compaction failed");
            }
        });
    }
}
