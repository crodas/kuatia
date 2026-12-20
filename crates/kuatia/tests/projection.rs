//! Balance-projection correctness (ADR-0011). The projection-aware read must
//! always equal the authoritative live-posting sum. The projector must advance
//! the snapshot, and the answer must stay the same.

#![allow(missing_docs)]

use std::sync::Arc;

use kuatia::error::LedgerError;
use kuatia::ledger::{Ledger, ProjectionConfig};
use kuatia::mem_store::InMemoryStore;
use kuatia::store::BalanceCachePoint;
use kuatia_core::*;

/// An amount of `asset` in minor units. An amount compares by asset id, and the
/// tests register these same ids. So a row built here is equivalent to one read
/// back from the registry.
/// A cache point that pins `balance` at `watermark`. These tests assert on the
/// balance, so the turnover totals are filler and read as zero.
fn pinned(balance: Amount, watermark: i64) -> BalanceCachePoint {
    let asset = Arc::clone(balance.asset());
    BalanceCachePoint {
        balance,
        debit_total: Amount::zero(Arc::clone(&asset)),
        credit_total: Amount::zero(asset),
        watermark,
    }
}

fn money<V>(asset: AssetId, value: V) -> Amount
where
    Amount: TryFrom<(V, Arc<Asset>)>,
    <Amount as TryFrom<(V, Arc<Asset>)>>::Error: std::fmt::Debug,
{
    Amount::try_from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
        .expect("a non-negative test amount")
}

fn usd() -> AssetId {
    AssetId::new(1)
}

/// Register the assets these tests read. A balance read hydrates its asset from
/// the registry, so an unregistered one has no amount to report.
async fn register_assets(ledger: &Arc<Ledger>) {
    for (id, code, decimals) in [(1, "USD", 2), (2, "EUR", 2)] {
        ledger
            .create_asset(Asset::new(AssetId::new(id), code, "$", decimals))
            .await
            .unwrap();
    }
}

async fn no_overdraft(ledger: &Arc<Ledger>, id: i64) {
    ledger
        .store()
        .create_account(Account::debit_must_not_exceed_credit(id))
        .await
        .unwrap();
}

async fn overdraft(ledger: &Arc<Ledger>, id: i64) {
    ledger
        .store()
        .create_account(Account::new(id))
        .await
        .unwrap();
}

async fn deposit(ledger: &Arc<Ledger>, to: i64, amount: i64) {
    let transfer = TransferBuilder::new()
        .transfer(99, to, money(usd(), amount))
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap();
}

/// Current time as Unix milliseconds, the same clock the ledger stamps commits
/// and cache-point watermarks with, so a test can pin a watermark to "now".
fn unix_millis_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn pay(ledger: &Arc<Ledger>, from: i64, to: i64, amount: i64) {
    let transfer = TransferBuilder::new()
        .transfer(from, to, money(usd(), amount))
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap();
}

/// Assert the projection-aware read equals the authoritative live-posting sum
/// for every account, at every asset it might hold.
async fn assert_projection_matches(ledger: &Arc<Ledger>, ids: &[i64]) {
    for &id in ids {
        let authoritative = ledger
            .balance_exact(id, &usd())
            .await
            .unwrap()
            .minor_units();
        let projected = ledger.balance(id, &usd()).await.unwrap().minor_units();
        assert_eq!(
            projected, authoritative,
            "projected balance for account {id} diverged from the live sum"
        );
    }
}

/// The projector never runs here, so every projection is absent and the read
/// folds the whole history. The projection-aware read still equals the live sum
/// through deposits, pays that make change, and an overdraft offset posting.
#[tokio::test]
async fn projected_balance_matches_live_sum_without_refresh() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 10).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    // Several pays fragment account 1 into many change postings.
    pay(&ledger, 1, 2, 150).await;
    pay(&ledger, 1, 2, 70).await;
    pay(&ledger, 1, 2, 30).await;
    pay(&ledger, 2, 1, 40).await;
    // Overdraft: account 10 (empty balance) pays into a negative offset posting.
    pay(&ledger, 10, 2, 500).await;

    assert_projection_matches(&ledger, &[1, 2, 10, 99]).await;
}

/// An append of a cache point stores the balance directly, and the read still
/// equals the live sum. The append runs after every commit, which keeps this
/// deterministic. Grace 0 puts the watermark at "now", so every committed
/// transfer folds into the cache point and the tail is empty.
#[tokio::test]
async fn append_cache_point_snapshots_balance_and_preserves_answer() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            grace_ms: 0,
            ..ProjectionConfig::default()
        },
    ));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;
    pay(&ledger, 1, 2, 100).await;

    ledger
        .projection()
        .append_cache_point(1, &usd())
        .await
        .unwrap();

    // The cache point holds account 1's balance (1000 - 250 - 100) directly.
    let cache_point = ledger
        .store()
        .get_closest_balance_projections(&[(AccountId::new(1), usd())], i64::MAX)
        .await
        .unwrap()
        .remove(0)
        .expect("a cache point exists after append");
    assert_eq!(cache_point.point.balance, money(usd(), 650));
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 650);
    assert_projection_matches(&ledger, &[1, 2]).await;
}

/// Commit never writes a cache point: after commits with no read, none exists.
#[tokio::test]
async fn commit_does_not_write_cache_point() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    // No read has happened, so the lazy append never fired.
    assert!(
        ledger
            .store()
            .get_closest_balance_projections(&[(AccountId::new(1), usd())], i64::MAX)
            .await
            .unwrap()
            .remove(0)
            .is_none()
    );
}

/// A read appends a cache point once `snapshot_interval` credits and debits
/// accrue. The append is spawned in the background, and on the current-thread
/// test runtime it runs at the next yield.
#[tokio::test]
async fn read_appends_cache_point_after_interval() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            grace_ms: 0,
            snapshot_interval: 1,
            ..Default::default()
        },
    ));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    // This read folds >= 1 credit/debit for account 1, so it spawns an append.
    let _ = ledger.balance(1, &usd()).await.unwrap().minor_units();

    // Let the background append run, then confirm a cache point exists.
    let mut appeared = false;
    for _ in 0..1000 {
        tokio::task::yield_now().await;
        if ledger
            .store()
            .get_closest_balance_projections(&[(AccountId::new(1), usd())], i64::MAX)
            .await
            .unwrap()
            .remove(0)
            .is_some()
        {
            appeared = true;
            break;
        }
    }
    assert!(
        appeared,
        "a read past the interval should append a cache point"
    );
    assert_eq!(
        ledger.balance(1, &usd()).await.unwrap().minor_units(),
        ledger.balance_exact(1, &usd()).await.unwrap().minor_units()
    );
}

/// A first read bootstraps a cache point whatever the interval says, and a
/// later read below the interval adds no second one.
///
/// Without a row there is nothing for the storage debounce to key on, so every
/// read folds the whole history again. An account that never crosses the
/// interval would do that for as long as it is read. The fold spans the
/// account's transfers in every asset, and not only the one a caller asked
/// for. One row closes that, and the interval still governs every append after
/// it.
#[tokio::test]
async fn a_first_read_bootstraps_a_cache_point_then_the_interval_governs() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            grace_ms: 0,
            snapshot_interval: 1_000,
            ..Default::default()
        },
    ));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    // A handful of credits/debits, far below the 1000 interval.
    let bal = ledger.balance(1, &usd()).await.unwrap().minor_units();
    assert_eq!(
        bal,
        ledger.balance_exact(1, &usd()).await.unwrap().minor_units()
    );

    let mut first = None;
    for _ in 0..1000 {
        tokio::task::yield_now().await;
        first = ledger
            .store()
            .get_closest_balance_projections(&[(AccountId::new(1), usd())], i64::MAX)
            .await
            .unwrap()
            .remove(0);
        if first.is_some() {
            break;
        }
    }
    let first = first.expect("a first read bootstraps a cache point");

    // Now one exists, so the interval governs: a read with little new activity
    // appends no near-duplicate.
    let _ = ledger.balance(1, &usd()).await.unwrap();
    for _ in 0..1000 {
        tokio::task::yield_now().await;
    }
    let newest = ledger
        .store()
        .get_closest_balance_projections(&[(AccountId::new(1), usd())], i64::MAX)
        .await
        .unwrap()
        .remove(0)
        .expect("the bootstrapped row is still there");
    assert_eq!(
        newest.id, first.id,
        "a below-interval read must not append a second cache point"
    );
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), bal);
}

/// Snapshot plus a tail that is genuinely non-empty. A cache point is pinned to
/// the boundary between two commit batches, then more commits land strictly
/// after its watermark. So the read must fold `snapshot + tail`. It is neither
/// a whole-history live sum, which is the no-snapshot case, nor a snapshot that
/// already holds everything, which is the empty-tail case.
///
/// This is the watermark boundary the grace-0 and no-snapshot tests never
/// reach. An off-by-one at `watermark + 1` would drop a tail transfer here, or
/// count one twice.
#[tokio::test]
async fn snapshot_plus_nonempty_tail_matches_live_sum() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    // Batch 1: the snapshot will cover exactly this.
    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    // Pin a cache point at the batch-1/batch-2 boundary. Its balance is the
    // authoritative batch-1 sum (folded by the ledger, not by hand); its watermark
    // is a time at or after every batch-1 commit. Appended directly so the
    // watermark is controlled, independent of the lazy read-path grace.
    let snapshot = ledger.balance_exact(1, &usd()).await.unwrap();
    let watermark = unix_millis_now();
    ledger
        .store()
        .append_balance_projection(&AccountId::new(1), pinned(snapshot.clone(), watermark))
        .await
        .unwrap();

    // Cross the millisecond boundary so every batch-2 commit is stamped strictly
    // after the watermark and lands in the tail, never the snapshot.
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;

    // Batch 2: folded onto the snapshot as a non-empty tail (both credits and
    // debits for account 1).
    pay(&ledger, 1, 2, 100).await;
    pay(&ledger, 2, 1, 40).await;
    deposit(&ledger, 1, 500).await;

    // The read is snapshot + folded tail, and still equals the live sum.
    let projected = ledger.balance(1, &usd()).await.unwrap().minor_units();
    let authoritative = ledger.balance_exact(1, &usd()).await.unwrap().minor_units();
    assert_eq!(
        projected, authoritative,
        "snapshot + non-empty tail diverged from the live sum"
    );
    // Guard the test itself: the snapshot must have been partial, so the tail
    // actually carried value. Otherwise this silently degrades to the empty-tail
    // case the other tests already cover.
    assert_ne!(
        snapshot.minor_units(),
        authoritative,
        "the snapshot already held the full balance; the tail was empty"
    );
    assert_projection_matches(&ledger, &[1, 2]).await;
}

/// Deterministic xorshift64 PRNG so the property test is reproducible.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Property test over a long random sequence of every UTXO-shaped operation.
/// That covers deposits, pays that make change, overdraft offsets, several
/// assets, subaccounts and reversals. After every step, the projection-aware
/// read equals the authoritative live-posting sum for every (account, asset).
///
/// This is the empirical form of the argument that the terms cancel. A spend of
/// a whole posting, plus change as a new posting, make `snapshot + tail` fold
/// exactly to the live set. That holds in every shape the ledger can produce.
#[tokio::test]
async fn projection_matches_live_sum_across_random_utxo_history() {
    // Default grace (60s) over a sub-second run keeps every watermark before all
    // commits, so no cache point is appended and each read folds the full tail
    // (equal to the live sum). That makes the run deterministic and free of
    // same-millisecond append races; the invariant holds with or without a cache
    // point. The snapshot-plus-non-empty-tail path (a real snapshot with commits
    // folded on top) is covered deterministically by
    // `snapshot_plus_nonempty_tail_matches_live_sum`.
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            snapshot_interval: 4,
            ..ProjectionConfig::default()
        },
    ));
    register_assets(&ledger).await;

    // Accounts under test, including two subaccounts and both overdraft kinds.
    let no_overdraft_ids = [
        AccountId::new(1),
        AccountId::new(2),
        AccountId::new(3),
        AccountId::with_sub(1, 7),
    ];
    let overdraft_ids = [
        AccountId::new(10),
        AccountId::new(11),
        AccountId::with_sub(11, 3),
    ];
    for id in no_overdraft_ids {
        ledger
            .store()
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await
            .unwrap();
    }
    for id in overdraft_ids {
        ledger
            .store()
            .create_account(Account::new(id))
            .await
            .unwrap();
    }
    let ext = AccountId::new(99);
    ledger
        .store()
        .create_account(Account::new(ext))
        .await
        .unwrap();

    let accounts: Vec<AccountId> = no_overdraft_ids
        .iter()
        .chain(overdraft_ids.iter())
        .copied()
        .collect();
    let assets = [AssetId::new(1), AssetId::new(2)];

    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut receipts: Vec<TransferId> = Vec::new();

    for _ in 0..300 {
        let asset = assets[rng.below(assets.len() as u64) as usize];
        match rng.below(6) {
            // Deposit into a random account.
            0 => {
                let to = accounts[rng.below(accounts.len() as u64) as usize];
                let amount = 1 + rng.below(500) as i64;
                let t = TransferBuilder::new()
                    .transfer(ext, to, money(asset, amount))
                    .build()
                    .unwrap();
                if let Ok(r) = ledger.commit(t).await {
                    receipts.push(r.transfer_id);
                }
            }
            // Withdraw from a random account to the boundary.
            1 => {
                let from = accounts[rng.below(accounts.len() as u64) as usize];
                let amount = 1 + rng.below(200) as i64;
                let t = TransferBuilder::new()
                    .transfer(from, ext, money(asset, amount))
                    .build()
                    .unwrap();
                if let Ok(r) = ledger.commit(t).await {
                    receipts.push(r.transfer_id);
                }
            }
            // Reverse a previously committed transfer.
            2 if !receipts.is_empty() => {
                let id = receipts[rng.below(receipts.len() as u64) as usize];
                if let Ok(r) = ledger.reverse(&id).await {
                    receipts.push(r.transfer_id);
                }
            }
            // Compact one account's live set. It is balance neutral, so the
            // invariant below must not move (ADR-0021).
            5 => {
                let account = accounts[rng.below(accounts.len() as u64) as usize];
                let target = if rng.below(2) == 0 { account } else { ext };
                if let Ok(Some(r)) = ledger.compact(&target, asset).await {
                    receipts.push(r.transfer_id);
                }
            }
            // Pay between two random accounts (change / overdraft / cross-subaccount).
            _ => {
                let from = accounts[rng.below(accounts.len() as u64) as usize];
                let to = accounts[rng.below(accounts.len() as u64) as usize];
                if from == to {
                    continue;
                }
                let amount = 1 + rng.below(300) as i64;
                let t = TransferBuilder::new()
                    .transfer(from, to, money(asset, amount))
                    .build()
                    .unwrap();
                if let Ok(r) = ledger.commit(t).await {
                    receipts.push(r.transfer_id);
                }
            }
        }

        // Invariant: at rest after every step, the projection-aware read equals
        // the authoritative live-posting sum for every (account, asset).
        for account in accounts.iter().chain(std::iter::once(&ext)) {
            for asset in &assets {
                let authoritative = ledger
                    .balance_exact(account, asset)
                    .await
                    .unwrap()
                    .minor_units();
                let projected = ledger.balance(account, asset).await.unwrap().minor_units();
                assert_eq!(
                    projected, authoritative,
                    "projected != live sum for {account:?} / {asset:?}"
                );
            }
        }
    }
}

/// Concurrent commits from one funded account: after the dust settles, the
/// projection-aware read agrees with the live sum for every participant.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projection_matches_under_concurrent_commits() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    for id in 2..=9 {
        no_overdraft(&ledger, id).await;
    }
    overdraft(&ledger, 99).await;
    deposit(&ledger, 1, 1000).await;

    let mut handles = Vec::new();
    for payee in 2..=9 {
        let ledger = Arc::clone(&ledger);
        handles.push(tokio::spawn(async move {
            let transfer = TransferBuilder::new()
                .transfer(1, payee, money(usd(), 10))
                .build()
                .unwrap();
            let _ = ledger.commit(transfer).await;
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    assert_projection_matches(&ledger, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 99]).await;
}

/// An as-of read is bounded above by `as_of`. With no cache point anywhere, it
/// folds the history up to that instant, and the later commits are absent. A
/// real millisecond separates each batch, because two commits inside one
/// millisecond share a stamp and would make the boundary ambiguous.
#[tokio::test]
async fn balance_as_of_excludes_later_commits() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    let as_of = unix_millis_now();
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    deposit(&ledger, 1, 500).await;

    assert_eq!(
        ledger
            .balance_as_of(1, &usd(), as_of)
            .await
            .unwrap()
            .minor_units(),
        750,
        "the as-of read picked up a transfer committed after it"
    );
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 1250);
}

/// The as-of read takes the closest cache point at or before `as_of`, and folds
/// the window between the watermark of that point and `as_of` alone. So the two
/// derivations agree, and the later commits stay out. One derivation is the
/// pinned snapshot plus the bounded tail, and the other is the hand-computed
/// total.
///
/// The `assert_ne!` guards the test itself. A snapshot that already held the
/// as-of balance would leave the tail empty, and quietly reduce this to a case
/// the other tests cover.
#[tokio::test]
async fn balance_as_of_folds_a_bounded_tail_onto_its_cache_point() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    let snapshot = ledger.balance_exact(1, &usd()).await.unwrap();
    let watermark = unix_millis_now();
    ledger
        .store()
        .append_balance_projection(&AccountId::new(1), pinned(snapshot.clone(), watermark))
        .await
        .unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    deposit(&ledger, 1, 500).await;

    let as_of = unix_millis_now();
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    deposit(&ledger, 1, 300).await;

    assert_eq!(
        ledger
            .balance_as_of(1, &usd(), as_of)
            .await
            .unwrap()
            .minor_units(),
        1250,
        "snapshot plus bounded tail diverged from the total at as_of"
    );
    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 1550);
    assert_ne!(
        snapshot.minor_units(),
        1250,
        "the snapshot already held the as-of balance; the tail was empty"
    );
}

/// A cache point whose watermark is above `as_of` covers transfers the read
/// must not see. So the read falls back to the history below `as_of`.
#[tokio::test]
async fn balance_as_of_ignores_a_cache_point_above_it() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    let as_of = unix_millis_now();
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    deposit(&ledger, 1, 500).await;

    let full = ledger.balance_exact(1, &usd()).await.unwrap();
    ledger
        .store()
        .append_balance_projection(&AccountId::new(1), pinned(full.clone(), unix_millis_now()))
        .await
        .unwrap();

    assert_eq!(
        ledger
            .balance_as_of(1, &usd(), as_of)
            .await
            .unwrap()
            .minor_units(),
        750,
        "the as-of read used a cache point covering later commits"
    );
    assert_eq!(
        ledger.balance(1, &usd()).await.unwrap().minor_units(),
        full.minor_units()
    );
}

/// An as-of read appends no cache point, even past the interval that makes the
/// everyday read append one. The watermark of a new point comes from the
/// current clock, so it would name a window the as-of read never looked at.
#[tokio::test]
async fn balance_as_of_appends_no_cache_point() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            grace_ms: 0,
            snapshot_interval: 1,
            ..Default::default()
        },
    ));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    let _ = ledger
        .balance_as_of(1, &usd(), unix_millis_now())
        .await
        .unwrap()
        .minor_units();

    for _ in 0..1000 {
        tokio::task::yield_now().await;
    }
    assert!(
        ledger
            .store()
            .get_closest_balance_projections(&[(AccountId::new(1), usd())], i64::MAX)
            .await
            .unwrap()
            .remove(0)
            .is_none(),
        "an as-of read appended a cache point"
    );
}

/// Both ends of the history: before the first commit an account holds nothing,
/// and an `as_of` past every commit is the everyday balance.
#[tokio::test]
async fn balance_as_of_outside_the_committed_history() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    no_overdraft(&ledger, 2).await;
    overdraft(&ledger, 99).await;

    let before = unix_millis_now();
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    deposit(&ledger, 1, 1000).await;
    pay(&ledger, 1, 2, 250).await;

    assert_eq!(
        ledger
            .balance_as_of(1, &usd(), before)
            .await
            .unwrap()
            .minor_units(),
        0
    );
    assert_eq!(
        ledger
            .balance_as_of(1, &usd(), i64::MAX)
            .await
            .unwrap()
            .minor_units(),
        ledger.balance(1, &usd()).await.unwrap().minor_units()
    );
}

/// The lazy compaction rides the cache-point trigger. A read spawns the same
/// background task, and that task folds the live set once it is past
/// `compaction_threshold`. The balance is the same before and after, which is
/// the whole safety argument for doing this off a read (ADR-0021).
#[tokio::test]
async fn a_read_compacts_a_fragmented_live_set() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            grace_ms: 0,
            snapshot_interval: 1,
            compaction_threshold: 3,
            ..Default::default()
        },
    ));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    // Distinct amounts: identical deposits are one content-addressed transfer.
    for amount in [100, 200, 300, 400] {
        deposit(&ledger, 1, amount).await;
    }
    // Held as an amount, so the comparison below covers the direction too.
    let before = ledger.balance_exact(99, &usd()).await.unwrap();
    assert_eq!(before.direction(), Direction::Debit);
    assert_eq!(before.minor_units(), 1000);

    let _ = ledger.balance(99, &usd()).await.unwrap();

    let mut folded = false;
    for _ in 0..1000 {
        tokio::task::yield_now().await;
        if ledger
            .store()
            .live_posting_count(&AccountId::new(99), &usd())
            .await
            .unwrap()
            == 1
        {
            folded = true;
            break;
        }
    }
    assert!(folded, "a read past the threshold should compact");
    assert_eq!(ledger.balance_exact(99, &usd()).await.unwrap(), before);
    assert_eq!(ledger.balance(99, &usd()).await.unwrap(), before);
}

/// An account below the threshold is left alone, so an ordinary read writes no
/// posting.
#[tokio::test]
async fn a_read_below_the_threshold_compacts_nothing() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(
        ProjectionConfig {
            grace_ms: 0,
            snapshot_interval: 1,
            compaction_threshold: 10,
            ..Default::default()
        },
    ));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    for amount in [100, 200, 300] {
        deposit(&ledger, 1, amount).await;
    }
    let _ = ledger.balance(99, &usd()).await.unwrap();
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        ledger
            .store()
            .live_posting_count(&AccountId::new(99), &usd())
            .await
            .unwrap(),
        3
    );
}

// ---------------------------------------------------------------------------
// A caller-supplied commit time (ADR-0030, which amends ADR-0016)
// ---------------------------------------------------------------------------

/// An import commits at the instant the source ledger recorded, with no sleep
/// and no clock. The projection invariant still holds, which is what ADR-0016
/// feared a supplied time would break.
#[tokio::test]
async fn an_imported_transfer_commits_at_its_own_instant() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    let at = 1_700_000_000_000;
    let transfer = TransferBuilder::new()
        .transfer(99, 1, money(usd(), 1000))
        .reference("import")
        .created_at(at)
        .build()
        .unwrap();
    let receipt = ledger.commit(transfer).await.unwrap();

    let record = ledger
        .store()
        .get_transfer(&receipt.transfer_id)
        .await
        .unwrap()
        .expect("the import is stored");
    assert_eq!(record.created_at, at);
    assert_projection_matches(&ledger, &[1]).await;
}

/// The commit instant is outside the content address, so an entry imported with
/// its original movements, reference and value date keeps the id it had. That
/// is the property that makes a backfill worth doing at all.
#[tokio::test]
async fn an_imported_transfer_keeps_the_id_it_had() {
    let built = |at: Option<i64>| {
        let mut b = TransferBuilder::new()
            .transfer(99, 1, money(usd(), 1000))
            .reference("same");
        if let Some(at) = at {
            b = b.created_at(at);
        }
        b.build().unwrap()
    };

    let native = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&native).await;
    no_overdraft(&native, 1).await;
    overdraft(&native, 99).await;
    let original = native.commit(built(None)).await.unwrap();

    let imported_into = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&imported_into).await;
    no_overdraft(&imported_into, 1).await;
    overdraft(&imported_into, 99).await;
    let imported = imported_into
        .commit(built(Some(1_700_000_000_000)))
        .await
        .unwrap();

    assert_eq!(
        original.transfer_id, imported.transfer_id,
        "the commit instant must not reach the content address"
    );
}

/// The guard ADR-0030 rests on. A time at or below an existing cache point
/// would place the row behind the watermark, where `balance` would never fold
/// it while `balance_exact` counted it. The commit is refused, and nothing is
/// written.
#[tokio::test]
async fn a_commit_time_at_or_below_a_cache_point_is_refused() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    let snapshot = ledger.balance_exact(1, &usd()).await.unwrap();
    let watermark = unix_millis_now();
    ledger
        .store()
        .append_balance_projection(&AccountId::new(1), pinned(snapshot, watermark))
        .await
        .unwrap();

    for supplied in [watermark - 1, watermark] {
        let transfer = TransferBuilder::new()
            .transfer(99, 1, money(usd(), 500))
            .reference(format!("behind-{supplied}"))
            .created_at(supplied)
            .build()
            .unwrap();
        let err = ledger
            .commit(transfer)
            .await
            .expect_err("a row behind the watermark must be refused");
        match err {
            LedgerError::CommitTimeBehindWatermark {
                account,
                supplied: got,
                watermark: against,
                ..
            } => {
                assert_eq!(account, AccountId::new(1));
                assert_eq!(got, supplied);
                assert_eq!(against, watermark);
            }
            other => panic!("expected CommitTimeBehindWatermark, got {other:?}"),
        }
    }

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 1000);
    assert_projection_matches(&ledger, &[1]).await;
}

/// Above the watermark the same import commits, and the cached read folds it
/// like any other tail entry.
#[tokio::test]
async fn a_commit_time_above_a_cache_point_is_folded() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    let snapshot = ledger.balance_exact(1, &usd()).await.unwrap();
    let watermark = unix_millis_now();
    ledger
        .store()
        .append_balance_projection(&AccountId::new(1), pinned(snapshot, watermark))
        .await
        .unwrap();

    let transfer = TransferBuilder::new()
        .transfer(99, 1, money(usd(), 500))
        .reference("ahead")
        .created_at(watermark + 1)
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap();

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 1500);
    assert_projection_matches(&ledger, &[1]).await;
}

/// The guard covers the batch path too, and it names the leg at fault. The
/// batch is atomic, so nothing of it applies.
#[tokio::test]
async fn a_batch_leg_behind_a_cache_point_is_refused() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    deposit(&ledger, 1, 1000).await;
    let snapshot = ledger.balance_exact(1, &usd()).await.unwrap();
    let watermark = unix_millis_now();
    ledger
        .store()
        .append_balance_projection(&AccountId::new(1), pinned(snapshot, watermark))
        .await
        .unwrap();

    let legs = [
        TransferBuilder::new()
            .transfer(99, 1, money(usd(), 100))
            .reference("ahead")
            .created_at(watermark + 10)
            .build()
            .unwrap(),
        TransferBuilder::new()
            .transfer(99, 1, money(usd(), 200))
            .reference("behind")
            .created_at(watermark - 10)
            .build()
            .unwrap(),
    ];
    let err = ledger.commit_all(&legs).await.unwrap_err();
    match err {
        LedgerError::BatchRejected { index, source } => {
            assert_eq!(index, 1);
            assert!(
                matches!(*source, LedgerError::CommitTimeBehindWatermark { .. }),
                "expected CommitTimeBehindWatermark, got {source:?}"
            );
        }
        other => panic!("expected BatchRejected, got {other:?}"),
    }

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 1000);
}

/// An account with no cache point has no watermark to sit behind, so an import
/// into a fresh ledger takes any instant. That is the ordinary backfill.
#[tokio::test]
async fn an_import_into_a_fresh_ledger_takes_any_instant() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    for (i, amount) in [(0, 100), (1, 200), (2, 300)] {
        let transfer = TransferBuilder::new()
            .transfer(99, 1, money(usd(), amount))
            .reference(format!("leg-{i}"))
            .created_at(1_600_000_000_000 + i)
            .build()
            .unwrap();
        ledger.commit(transfer).await.unwrap();
    }

    assert_eq!(ledger.balance(1, &usd()).await.unwrap().minor_units(), 600);
    assert_projection_matches(&ledger, &[1]).await;
}

/// A transfer with no supplied instant still takes the clock, which is what
/// every native commit does.
#[tokio::test]
async fn a_transfer_with_no_supplied_instant_takes_the_clock() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    register_assets(&ledger).await;
    no_overdraft(&ledger, 1).await;
    overdraft(&ledger, 99).await;

    let before = unix_millis_now();
    let receipt = ledger
        .commit(
            TransferBuilder::new()
                .transfer(99, 1, money(usd(), 100))
                .reference("native")
                .build()
                .unwrap(),
        )
        .await
        .unwrap();
    let after = unix_millis_now();

    let record = ledger
        .store()
        .get_transfer(&receipt.transfer_id)
        .await
        .unwrap()
        .expect("the commit is stored");
    assert!(
        (before..=after).contains(&record.created_at),
        "{} is outside [{before}, {after}]",
        record.created_at
    );
}
