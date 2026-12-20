//! Balances: the authoritative live-posting sum, the everyday cached read, and
//! the append-only cache points that keep that read fast (ADR-0007, ADR-0011).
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
//! `balance_exact` once no commit is in flight**. Cache points are a pure
//! optimization that shortens the tail. Correctness never depends on them, and
//! reconciliation derives the authoritative value again to check it against a
//! cache point.
//!
//! No read here takes a transaction, so what "in flight" costs is worth
//! stating. [`balance_exact`](Ledger::balance_exact) is one exact aggregate, so
//! a concurrent commit cannot split it. [`balance`](Ledger::balance),
//! [`balance_as_of`](Ledger::balance_as_of) and
//! [`turnover`](Ledger::turnover) each read a cache point and then fold a tail,
//! which is two statements, so a commit between them is visible to the second
//! and not the first. [`balances`](Ledger::balances) and
//! [`holdings`](Ledger::holdings) are a read per subaccount or asset, so the
//! entries of one answer can come from different instants. Every one of them
//! answers from committed state, because a commit is one store transaction
//! (ADR-0012). An application that needs two figures from one instant takes
//! that above the library.
//!
//! Balances are always computed in Rust with checked arithmetic and are never
//! summed across subaccounts (ADR-0007).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tracing::instrument;

use kuatia_core::internals;
use kuatia_core::internals::Cent;
use kuatia_core::{
    AccountId, Amount, Asset, AssetId, Direction, Posting, PostingId, Totals, is_compaction,
    is_reversal,
};
use kuatia_storage::store::{BalanceCachePoint, Store, TransferQuery, TransferRecord};

use super::{Ledger, now_millis};
use crate::error::LedgerError;

/// A single subaccount's balance. Balances are always reported per subaccount
/// and never summed across them (ADR-0007).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SubAccountBalance {
    /// The subaccount this balance belongs to.
    pub account: AccountId,
    /// What that subaccount holds, with the asset it is denominated in.
    pub amount: Amount,
}

// ---------------------------------------------------------------------------
// Cache-point internals (ADR-0011): fold committed-transfer deltas onto a
// snapshot. Private to this module; the read/reconcile entry points are on
// `Ledger` below.
// ---------------------------------------------------------------------------

/// What a window of committed transfers did to one `(account, asset)`.
///
/// `delta` is the signed net the balance moves by. `debit` and `credit` are
/// the gross flow: what a counterparty paid in, and what the account paid out.
///
/// The two sides of an envelope are not the two sides of the book, so the legs
/// cannot be counted one by one. A posting of 100 consumed to pay 30 would
/// read as a debit of 100 and a credit of 70 in change. A folded live set
/// would read as traffic, although compaction moves no money. Both inflate the
/// figure with mechanics the account never transacted.
///
/// So the credit side counts only the legs that face a counterparty, and the
/// debit side is whatever those leave to explain:
///
/// - A created credit leg counts as a credit when it carries a `payer`. That
///   is what marks it as the destination of a movement, and not change or a
///   fold.
/// - A consumed debit leg counts as a credit too. Removing a debit returns
///   value, which is how a reversal undoes the debit side of an entry.
/// - The debit side is `credit − delta`. An account's balance can only rise by
///   a credit, so whatever the credits do not account for went out.
/// - A compaction is skipped. It consumes a live set and creates its net, so
///   it is balance neutral by construction and no part of it is flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fold {
    /// The signed net.
    pub delta: Cent,
    /// Gross debit over the window, as a magnitude.
    pub debit: Cent,
    /// Gross credit over the window, as a magnitude.
    pub credit: Cent,
    /// How many legs were seen, which is what the snapshot interval counts.
    pub count: u64,
}

impl Fold {
    const ZERO: Self = Self {
        delta: Cent::ZERO,
        debit: Cent::ZERO,
        credit: Cent::ZERO,
        count: 0,
    };
}

/// Fold a set of committed transfers into the [`Fold`] for one
/// `(account, asset)`.
///
/// Consumed postings are resolved from the immutable table in one batch,
/// because an envelope carries only their ids. Each record is then measured on
/// its own, because the flow of an entry is a property of that entry. All
/// arithmetic is checked, in Rust.
async fn fold_account_delta(
    store: &dyn Store,
    account: &AccountId,
    asset: &AssetId,
    records: &[TransferRecord],
) -> Result<Fold, LedgerError> {
    // One batch read for every consumed id across the window. An id can repeat
    // across records only if the same posting were spent twice, which the
    // commit guard forbids, so the map is keyed once per id.
    let mut consumed_ids: Vec<PostingId> = Vec::new();
    let mut seen: HashSet<PostingId> = HashSet::new();
    for record in records {
        for id in record.envelope.consumes() {
            if seen.insert(*id) {
                consumed_ids.push(*id);
            }
        }
    }
    let mut spent: HashMap<PostingId, Posting> = HashMap::new();
    if !consumed_ids.is_empty() {
        for posting in store.get_postings(&consumed_ids).await? {
            spent.insert(posting.id, posting);
        }
    }

    let mut fold = Fold::ZERO;
    for record in records {
        let mut entry_delta = Cent::ZERO;
        let mut entry_credit = Cent::ZERO;

        for np in record.envelope.creates() {
            if np.owner != *account || np.asset() != *asset {
                continue;
            }
            // The delta is a net, so it reads the directed value. The turnover
            // below is a magnitude, so it reads the magnitude. Both are the
            // same type and only the accessor says which, so each line states
            // the one it means.
            entry_delta = entry_delta.checked_add(internals::signed(&np.amount))?;
            fold.count += 1;
            // A leg whose payer is its own owner is change, so no value came
            // from anywhere. On the credit side that keeps change out of the
            // turnover; on the debit side it takes back the part of a consumed
            // issuance that the entry returned, which the sum below added whole.
            let is_change = np.payer == Some(*account);
            let direction = np.amount.direction();
            if direction.is_credit() && np.payer.is_some() && !is_change {
                entry_credit = entry_credit.checked_add(internals::magnitude(&np.amount))?;
            }
            if direction.is_debit() && is_change {
                entry_credit = entry_credit.checked_sub(internals::magnitude(&np.amount))?;
            }
        }
        for id in record.envelope.consumes() {
            let Some(posting) = spent.get(id) else {
                continue;
            };
            if posting.owner != *account || posting.asset() != *asset {
                continue;
            }
            // A consumed posting is a deleted leg, so its own side still signs
            // it and the subtraction removes it.
            entry_delta = entry_delta.checked_sub(internals::signed(&posting.amount))?;
            fold.count += 1;
            if posting.amount.direction().is_debit() {
                entry_credit = entry_credit.checked_add(internals::magnitude(&posting.amount))?;
            }
        }

        fold.delta = fold.delta.checked_add(entry_delta)?;
        if is_compaction(&record.envelope) {
            continue;
        }
        // A reversal moves value once per account, and the gross is the net.
        // Counting its legs the ordinary way would read the whole re-created
        // leg as a credit, where only the part the original took away came
        // back: the rest is change the account never lost. So the credit side
        // of a reversal is what its delta gained, and the debit side is what
        // the delta lost.
        if is_reversal(&record.envelope) {
            entry_credit = if entry_delta.is_positive() {
                entry_delta
            } else {
                Cent::ZERO
            };
        }
        fold.credit = fold.credit.checked_add(entry_credit)?;
        fold.debit = fold
            .debit
            .checked_add(entry_credit.checked_sub(entry_delta)?)?;
    }

    Ok(fold)
}

/// Load the committed transfers that `account` takes part in, with a commit
/// time in `[from_ts, to_ts)`, where both bounds are optional. Then fold them
/// into the [`Fold`] for that `(account, asset)`. `from_ts == None` spans from
/// the first transfer; `to_ts == None` spans to the newest committed one.
pub(super) async fn fold_tail(
    store: &dyn Store,
    account: &AccountId,
    asset: &AssetId,
    from_ts: Option<i64>,
    to_ts: Option<i64>,
) -> Result<Fold, LedgerError> {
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

/// Refuse a supplied commit time that falls at or below a cache point any of
/// `keys` already holds.
///
/// ADR-0016 rejected a caller-set commit time for exactly one reason: such a
/// row lands behind a watermark, so `balance` leaves it out while
/// `balance_exact` counts it, and the two disagree with no error.
/// [ADR-0030](../../../doc/adr/0030-a-caller-supplied-commit-time.md) answers
/// that by making the case impossible instead of tolerable.
///
/// `i64::MAX` asks for the newest cache point, because the store has no clock
/// and `get_closest_balance_projection` answers at or before what it is given.
pub(super) async fn guard_commit_time(
    store: &dyn Store,
    supplied: i64,
    keys: &[(AccountId, AssetId)],
) -> Result<(), LedgerError> {
    // One read for every key the commit touches. A key with no cache point is a
    // hole, and a hole bounds nothing.
    let points = store
        .get_closest_balance_projections(keys, i64::MAX)
        .await?;
    for ((account, asset), point) in keys.iter().zip(points) {
        let Some(point) = point else {
            continue;
        };
        if supplied <= point.point.watermark {
            return Err(LedgerError::CommitTimeBehindWatermark {
                account: *account,
                asset: *asset,
                supplied,
                watermark: point.point.watermark,
            });
        }
    }
    Ok(())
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
/// and it needs no lease, lock or CAS (ADR-0011). `debounce_ms == 0` disables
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
        .get_closest_balance_projections(&[(*account, asset.id)], new_watermark)
        .await?
        .remove(0);
    let (snapshot, from_ts): (Fold, Option<i64>) = match closest {
        // Storage-based debounce: a cache point within `debounce_ms` below the
        // target already shortens the tail enough, so skip the fold. This is what
        // collapses a per-read fan-out into at most one fold per debounce window.
        Some(p) if new_watermark.saturating_sub(p.point.watermark) < debounce_ms => {
            return Ok(());
        }
        // A cache point already covers this watermark: nothing to add. (Also the
        // debounce == 0 stop, so an exact-or-newer watermark is never duplicated.)
        Some(p) if p.point.watermark >= new_watermark => return Ok(()),
        Some(p) => (
            // The fold keeps a signed delta and two magnitudes, which is the
            // same split the cache-point columns keep.
            Fold {
                delta: internals::signed(&p.point.balance),
                debit: internals::magnitude(&p.point.debit_total),
                credit: internals::magnitude(&p.point.credit_total),
                count: 0,
            },
            Some(p.point.watermark.saturating_add(1)),
        ),
        None => (Fold::ZERO, None),
    };
    let tail = fold_tail(
        store,
        account,
        &asset.id,
        from_ts,
        Some(new_watermark.saturating_add(1)),
    )
    .await?;
    // Not enough new activity since the closest cache point to earn a new row.
    if tail.count < min_new {
        return Ok(());
    }
    let point = BalanceCachePoint {
        balance: internals::from_signed(
            Arc::clone(&asset),
            snapshot.delta.checked_add(tail.delta)?,
        ),
        debit_total: internals::directed(
            Arc::clone(&asset),
            Direction::Debit,
            snapshot.debit.checked_add(tail.debit)?,
        ),
        credit_total: internals::directed(
            asset,
            Direction::Credit,
            snapshot.credit.checked_add(tail.credit)?,
        ),
        watermark: new_watermark,
    };
    store.append_balance_projection(account, point).await?;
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
        Ok(self
            .store
            .live_balances(&[(*account, *asset)])
            .await?
            .remove(0))
    }

    /// The everyday balance read for one subaccount and asset (ADR-0011). It is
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
            .get_closest_balance_projections(&[(*account, *asset)], now)
            .await?
            .remove(0);
        let value = match closest {
            Some(p) => {
                let tail = fold_tail(
                    self.store(),
                    account,
                    asset,
                    Some(p.point.watermark.saturating_add(1)),
                    None,
                )
                .await?;
                if tail.count >= self.projection.snapshot_interval {
                    self.spawn_append(
                        *account,
                        Arc::clone(&row),
                        self.projection.snapshot_interval,
                    );
                }
                internals::signed(&p.point.balance).checked_add(tail.delta)?
            }
            // No cache point: the authoritative live sum is O(live postings),
            // cheaper than folding the whole history. Bootstrap a cache point in
            // the background, forced past `snapshot_interval`: without a row
            // there is nothing for the storage debounce to key on, so every
            // read here folds the whole history again, and an account that
            // never crosses the interval would do that forever.
            None => {
                let live = self.store.live_balances(&[(*account, *asset)]).await?;
                let live = internals::signed(&live[0]);
                self.spawn_append(*account, Arc::clone(&row), 0);
                live
            }
        };
        Ok(internals::from_signed(row, value))
    }

    /// The gross debit and credit of one `(account, asset)` over its whole
    /// history.
    ///
    /// A balance says where an account stands. A turnover says how much passed
    /// through it, which a balance cannot. An account that took in 10000 and
    /// paid out 10000 stands at zero, and it is not idle. Both totals are
    /// magnitudes and both are monotonic, because nothing decrements a
    /// turnover.
    ///
    /// It counts what the account transacted and not which postings carried
    /// it. A floored payer that spends a posting of 100 to pay 30 reports a
    /// debit of 30. The change of 70 never left the account. A compaction
    /// reports nothing at all, because a folded live set moves no money. Value
    /// routed through a clearing account inside one entry does count on both
    /// sides, because a counterparty stands on each.
    ///
    /// So the two totals face each other across the ledger: every debit of 30
    /// has a credit of 30 against it. The mechanical figures, which are the
    /// postings consumed and created, stay recoverable from the posting rows.
    ///
    /// It reads the cached cache point plus the folded tail, exactly as
    /// [`balance`](Ledger::balance) does, and it stays bounded by one account
    /// (ADR-0020).
    pub async fn turnover(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
    ) -> Result<Totals, LedgerError> {
        let account = account.try_into().map_err(Into::into)?;
        let asset = asset.into();
        let row = self.asset_by_id(&asset).await?;
        let closest = self
            .store
            .get_closest_balance_projections(&[(account, asset)], now_millis()?)
            .await?
            .remove(0);
        let (snapshot, from_ts) = match &closest {
            Some(p) => (
                (
                    internals::magnitude(&p.point.debit_total),
                    internals::magnitude(&p.point.credit_total),
                ),
                Some(p.point.watermark.saturating_add(1)),
            ),
            None => ((Cent::ZERO, Cent::ZERO), None),
        };
        let tail = fold_tail(self.store(), &account, &asset, from_ts, None).await?;
        // Each total points the way its own field names, so the pair reads as
        // a journal entry and their sum is the balance.
        Ok(Totals {
            debit: internals::directed(
                Arc::clone(&row),
                Direction::Debit,
                snapshot.0.checked_add(tail.debit)?,
            ),
            credit: internals::directed(
                row,
                Direction::Credit,
                snapshot.1.checked_add(tail.credit)?,
            ),
        })
    }

    /// The balance of `account`, oriented to the side the account is normally
    /// on.
    ///
    /// A balance names its own direction, so a reader already knows which side
    /// it stands on. What a chart of accounts wants is different: every balance
    /// as a figure on the account's own normal side, and a figure on the other
    /// side marked as a contra balance. This read gives that.
    ///
    /// - An account with
    ///   [`CREDIT_NORMAL`](kuatia_core::AccountFlags::CREDIT_NORMAL) is
    ///   normally net credited, so its balance is returned as it stands.
    /// - An account without the flag is debit normal, which is the default, so
    ///   its balance comes back reversed.
    ///
    /// **The direction of what comes back is not the direction of a leg.** It
    /// says whether the account stands on its normal side: a credit means it
    /// does, and a debit means a contra balance. The flag enforces nothing, so
    /// nothing stops one.
    ///
    /// This reads [`balance`](Ledger::balance), so it carries the same cache
    /// behaviour, and it stays bounded by one account (ADR-0020).
    pub async fn balance_in_normal_side(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
        asset: impl Into<AssetId>,
    ) -> Result<Amount, LedgerError> {
        let account = account.try_into().map_err(Into::into)?;
        let asset = asset.into();
        let balance = self.balance_of(&account, &asset).await?;
        let row = self.get_account(account).await?;
        if row.is_credit_normal() {
            return Ok(balance);
        }
        Ok(balance.reversed())
    }

    /// The balance as it stood at `as_of`, a commit instant in unix
    /// milliseconds. It is the closest cache point at or before `as_of`, plus
    /// the tail of the transfers committed after the watermark of that point.
    /// That tail runs up to `as_of` (ADR-0011).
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
            .get_closest_balance_projections(&[(*account, *asset)], as_of)
            .await?
            .remove(0);
        let from_ts = closest
            .as_ref()
            .map(|p| p.point.watermark.saturating_add(1));
        let tail = fold_tail(
            self.store(),
            account,
            asset,
            from_ts,
            Some(as_of.saturating_add(1)),
        )
        .await?;
        let value = match closest {
            Some(p) => internals::signed(&p.point.balance).checked_add(tail.delta)?,
            None => tail.delta,
        };
        Ok(internals::from_signed(
            self.asset_by_id(asset).await?,
            value,
        ))
    }

    /// Report the per-subaccount balances of a base account for one asset.
    ///
    /// One entry per non-closed subaccount, each read through the everyday
    /// cached [`balance`](Ledger::balance), so every balance read takes one
    /// path. `sub == None` spans every subaccount of the base id of `account`;
    /// `Some(s)` restricts to that one. Balances are never summed across
    /// subaccounts (ADR-0007).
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
    /// subaccounts that were created and later closed (ADR-0007).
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

    /// Spawn the best-effort background maintenance of one `(account, asset)`.
    /// That is a cache point gated on `snapshot_interval` new credits and
    /// debits, then a compaction gated on `compaction_threshold` live
    /// postings. It takes a `Ledger` clone, which is another handle on the
    /// same store, so it runs from a `&self` read.
    ///
    /// `min_new` is the gate the append answers to: the configured interval
    /// for a cache point that already exists, and zero to bootstrap the first
    /// one.
    ///
    /// Both halves are disposable work, so a failure is logged and dropped.
    /// The next read tries again, and neither the balance nor the live set is
    /// wrong in the meantime.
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
            // (ADR-0021).
            if let Err(err) = ledger.compact_if_fragmented(&account, &id).await {
                tracing::warn!(?account, asset = ?id, error = %err, "posting compaction failed");
            }
        });
    }
}
