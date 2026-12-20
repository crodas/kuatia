//! What a commit costs, and what each batch verb buys.
//!
//! ADR-0024 and ADR-0027 both claim that a batch amortises a cost, and neither
//! says what cost. An in-memory store does no `fsync`, so the figure here is the
//! engine alone: resolve, validate, and the per-envelope sequence. The
//! `durability` benchmark beside it carries the cost of a real write.
//!
//! Every fixture here starts from a fresh ledger of a stated size, and each
//! measured iteration commits once into it. A ledger is append-only, so a
//! benchmark that keeps committing into one store measures a cost that climbs
//! while it measures. `InMemoryStore` makes that worse: it holds the live
//! postings in one map with no per-account index, so a per-account read scans
//! every live posting in the store. The size of the fixture is therefore a
//! parameter here, and never something the measurement itself grows.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput};
use kuatia::ledger::ProjectionConfig;
use kuatia::prelude::*;

/// The payer, which permits overdraft so it mints whatever its own credit legs
/// do not cover (ADR-0034).
const EXTERNAL: i64 = 99;
/// The account under measurement, which forbids overdraft so its live set is
/// what the balance guard sums.
const FLOORED: i64 = 1;
/// The destination of a spend. It permits overdraft, so no balance of it is
/// loaded and the figure stays the cost of the debit side alone.
const SINK: i64 = 2;

/// A projection that never fires on its own, so a commit measures the commit and
/// not a background append or compaction.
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

async fn new_ledger() -> (Arc<Ledger>, Arc<Asset>) {
    let ledger =
        Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(inert_projection()));
    let usd = ledger.asset("USD", "$", 2).await.expect("register asset");
    ledger
        .create_account(Account::new(EXTERNAL))
        .await
        .expect("create external");
    ledger
        .create_account(Account::new(SINK))
        .await
        .expect("create sink");
    ledger
        .create_account(Account::debit_must_not_exceed_credit(FLOORED))
        .await
        .expect("create floored");
    (ledger, usd)
}

/// Give `FLOORED` exactly `count` live postings, each large enough that a spend
/// of one minor unit consumes one posting and creates change. The set then
/// holds its size across the whole measurement.
async fn live_set(ledger: &Arc<Ledger>, usd: &Arc<Asset>, count: usize) {
    for i in 0..count {
        ledger
            .transfer(EXTERNAL, FLOORED, (1_000_000i64, usd), format!("seed-{i}"))
            .await
            .expect("seed the live set");
    }
}

fn pay(from: i64, to: i64, usd: &Arc<Asset>, reference: &str) -> Transfer {
    TransferBuilder::new()
        .transfer(from, to, (1i64, usd))
        .reference(reference)
        .build()
        .expect("build transfer")
}

/// The engine floor: neither side carries a balance bound, so the commit reads
/// no posting and loads no balance. Everything above this figure is the cost of
/// a guard.
fn unguarded_commit(c: &mut Criterion) {
    let rt = runtime();
    c.bench_function("commit/unguarded", |b| {
        b.iter_batched(
            || rt.block_on(new_ledger()),
            |(ledger, usd)| {
                let receipt = rt.block_on(async {
                    ledger
                        .commit(pay(EXTERNAL, SINK, &usd, "unguarded"))
                        .await
                        .unwrap()
                });
                // Returned, not dropped here: criterion drops an output after
                // the measurement, and freeing a whole fixture inside the timed
                // region would be read as the cost of the commit.
                (ledger, black_box(receipt))
            },
            BatchSize::PerIteration,
        );
    });
}

/// What the live set of an account costs the commit that touches it. Selection
/// reads the set once and nothing else does, because ADR-0034 removed the
/// balance guard that summed it a second time. This is the figure that says
/// when compaction stops being optional (ADR-0021).
fn commit_against_live_set(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("commit/live_set");
    group.sample_size(20);
    for size in [1usize, 16, 128, 1024] {
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |b, &size| {
            b.iter_batched(
                || {
                    rt.block_on(async {
                        let (l, usd) = new_ledger().await;
                        live_set(&l, &usd, size).await;
                        (l, usd)
                    })
                },
                |(ledger, usd)| {
                    let receipt = rt.block_on(async {
                        ledger
                            .commit(pay(FLOORED, SINK, &usd, "spend"))
                            .await
                            .unwrap()
                    });
                    (ledger, black_box(receipt))
                },
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

/// The three ways to apply many transfers: one commit each, one atomic batch,
/// and one independent batch. Neither side carries a bound, so the figure is the
/// per-envelope sequence and the transaction boundary.
fn batch_verbs(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("batch");
    group.throughput(Throughput::Elements(32));

    group.sample_size(20);

    group.bench_function("commit_in_a_loop/32", |b| {
        b.iter_batched(
            || rt.block_on(new_ledger()),
            |(ledger, usd)| {
                let receipts = rt.block_on(async {
                    let mut receipts = Vec::with_capacity(32);
                    for i in 0..32 {
                        let t = pay(EXTERNAL, SINK, &usd, &format!("loop-{i}"));
                        receipts.push(ledger.commit(t).await.unwrap());
                    }
                    receipts
                });
                (ledger, black_box(receipts))
            },
            BatchSize::PerIteration,
        );
    });

    group.bench_function("commit_all/32", |b| {
        b.iter_batched(
            || {
                let (ledger, usd) = rt.block_on(new_ledger());
                let transfers: Vec<_> = (0..32)
                    .map(|i| pay(EXTERNAL, SINK, &usd, &format!("all-{i}")))
                    .collect();
                (ledger, transfers)
            },
            |(ledger, transfers)| {
                let receipts = rt.block_on(async { ledger.commit_all(&transfers).await.unwrap() });
                (ledger, transfers, black_box(receipts))
            },
            BatchSize::PerIteration,
        );
    });

    group.bench_function("commit_each/32", |b| {
        b.iter_batched(
            || {
                let (ledger, usd) = rt.block_on(new_ledger());
                let transfers: Vec<_> = (0..32)
                    .map(|i| pay(EXTERNAL, SINK, &usd, &format!("each-{i}")))
                    .collect();
                (ledger, transfers)
            },
            |(ledger, transfers)| {
                let outcomes = rt.block_on(async { ledger.commit_each(&transfers).await });
                (ledger, transfers, black_box(outcomes))
            },
            BatchSize::PerIteration,
        );
    });

    group.finish();
}

fn main() {
    let mut c = Criterion::default().configure_from_args();
    unguarded_commit(&mut c);
    commit_against_live_set(&mut c);
    batch_verbs(&mut c);
    c.final_summary();
}
