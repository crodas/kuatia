//! What a read and a compaction cost against the live-set size.
//!
//! ADR-0011 claims that a cache point plus a folded tail keeps a balance read
//! cheap, and ADR-0021 claims that a compaction converges. Neither states a
//! figure, and both are claims about one number: how many live postings one
//! `(account, asset)` pair holds.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, BenchmarkId, Criterion};
use kuatia::ledger::ProjectionConfig;
use kuatia::prelude::*;

/// The payer, which permits overdraft so it mints whatever its own credit legs
/// do not cover (ADR-0034).
const EXTERNAL: i64 = 99;
/// The account under measurement, which forbids overdraft so its live set is
/// what selection reads.
const FLOORED: i64 = 1;

/// A projection that never fires on its own, so a read measures the fold and
/// not a background append.
fn inert_projection() -> ProjectionConfig {
    ProjectionConfig {
        grace_ms: i64::MAX,
        snapshot_interval: u64::MAX,
        compaction_threshold: 0,
        compaction_limit: 0,
    }
}

/// A tokio runtime for a benchmark body. Single threaded, because the figure
/// must be the cost of the work and not of a scheduler.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build runtime")
}

/// A second floored account, so a spending transfer has somewhere to go.
const PEER: i64 = 2;

/// The live-set sizes every claim here is stated against.
const SIZES: [usize; 4] = [1, 16, 128, 1024];

async fn new_ledger(projection: ProjectionConfig) -> (Arc<Ledger>, Arc<Asset>) {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(projection));
    let usd = ledger.asset("USD", "$", 2).await.expect("register asset");
    ledger
        .create_account(Account::new(EXTERNAL))
        .await
        .expect("create external");
    for id in [FLOORED, PEER] {
        ledger
            .create_account(Account::debit_must_not_exceed_credit(id))
            .await
            .expect("create floored");
    }
    (ledger, usd)
}

/// Give `FLOORED` a live set of `count` postings, one per funding transfer.
async fn fund_live_set(ledger: &Arc<Ledger>, usd: &Arc<Asset>, count: usize) {
    for i in 0..count {
        ledger
            .transfer(EXTERNAL, FLOORED, (1i64, usd), format!("fund-{i}"))
            .await
            .expect("fund");
    }
}

/// Resolve reads the live set of the account that owes a net and selects
/// greedily. ADR-0034 puts every bound on that pass, so this is the whole cost
/// of proving an entry correct.
fn resolve(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("resolve");
    for size in SIZES {
        let (ledger, usd) = rt.block_on(async {
            let (l, usd) = new_ledger(inert_projection()).await;
            fund_live_set(&l, &usd, size).await;
            (l, usd)
        });
        let transfer = TransferBuilder::new()
            .transfer(FLOORED, PEER, (1i64, &usd))
            .reference("bench-resolve")
            .build()
            .expect("build transfer");
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |b, _| {
            b.iter(|| rt.block_on(async { black_box(ledger.resolve(&transfer).await.unwrap()) }));
        });
    }
    group.finish();
}

/// `balance_exact` is one aggregate over the live set, and `balance` reads the
/// closest cache point and folds the tail. With no cache point the two do the
/// same work, which is the baseline the ADR-0011 claim is measured against.
fn balance(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("balance");
    for size in SIZES {
        let (ledger, usd) = rt.block_on(async {
            let (l, usd) = new_ledger(inert_projection()).await;
            fund_live_set(&l, &usd, size).await;
            (l, usd)
        });
        group.bench_with_input(BenchmarkId::new("exact", size), &size, |b, _| {
            b.iter(|| {
                rt.block_on(async {
                    black_box(ledger.balance_exact(FLOORED, &usd.id).await.unwrap())
                })
            });
        });
        group.bench_with_input(BenchmarkId::new("cached", size), &size, |b, _| {
            b.iter(|| {
                rt.block_on(async { black_box(ledger.balance(FLOORED, &usd.id).await.unwrap()) })
            });
        });
    }
    group.finish();
}

/// What live postings on *other* accounts cost a per-account read. They must
/// cost nothing: a balance bounds one account, so it has no business reading
/// the postings of another. `InMemoryStore` held every live posting in one map
/// and filtered it, so every live posting in the store was on that path. A read
/// moves no value, so this measures in steady state and the curve carries no
/// drift.
fn balance_beside_other_accounts(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("balance/other_accounts");
    for others in [0usize, 128, 1024] {
        let (ledger, usd) = rt.block_on(async {
            let (l, usd) = new_ledger(inert_projection()).await;
            fund_live_set(&l, &usd, 1).await;
            for i in 0..others {
                let other = 1000 + i as i64;
                l.create_account(Account::debit_must_not_exceed_credit(other))
                    .await
                    .expect("create another account");
                l.transfer(EXTERNAL, other, (1i64, &usd), format!("other-{i}"))
                    .await
                    .expect("fund another account");
            }
            (l, usd)
        });
        group.bench_with_input(BenchmarkId::from_parameter(others), &others, |b, _| {
            b.iter(|| {
                rt.block_on(async {
                    black_box(ledger.balance_exact(FLOORED, &usd.id).await.unwrap())
                })
            });
        });
    }
    group.finish();
}

/// One `compact` call folds the live set into a single posting. The call
/// consumes the state it measures, so each iteration rebuilds it.
fn compact(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("compact");
    group.sample_size(20);
    for size in SIZES {
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |b, &size| {
            b.iter_batched(
                || {
                    rt.block_on(async {
                        let (l, usd) = new_ledger(ProjectionConfig {
                            compaction_limit: usize::MAX,
                            ..inert_projection()
                        })
                        .await;
                        fund_live_set(&l, &usd, size).await;
                        (l, usd)
                    })
                },
                |(ledger, usd)| {
                    rt.block_on(async {
                        black_box(ledger.compact(FLOORED, &usd.id).await.unwrap())
                    })
                },
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

fn main() {
    let mut c = Criterion::default().configure_from_args();
    resolve(&mut c);
    balance(&mut c);
    balance_beside_other_accounts(&mut c);
    compact(&mut c);
    c.final_summary();
}
