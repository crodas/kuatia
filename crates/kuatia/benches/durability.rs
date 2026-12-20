//! What durability costs. The same commits as `commit.rs`, against a SQLite
//! file instead of memory.
//!
//! One commit is one store transaction (ADR-0012), so a file-backed store pays
//! one `fsync` per commit. `commit_all` pays one for the whole batch. That
//! difference is the reason the atomic batch verb exists, and nothing measured
//! it.
//!
//! Neither account here carries a balance bound, and no commit loads a balance,
//! because ADR-0034 leaves none to load. Each one does read the live set of the
//! payer, which holds no credit leg to spend and grows by one debit leg per
//! commit. Compaction is off here, so that set is unbounded and the scan over
//! it is part of every figure below. See doc/performance.md.
//!
//! `commit_in_a_loop/32` opens a fresh ledger per iteration for that reason. It
//! commits 32 times an iteration, so a ledger held across the run reaches
//! thousands of legs and the benchmark measures no fixed quantity. The other
//! two grow one leg an iteration and measure stably, so they keep one ledger
//! and the growth is inside the figure.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, Throughput};
use kuatia::ledger::ProjectionConfig;
use kuatia::prelude::*;

/// The payer, which permits overdraft so it mints what it owes. It holds no
/// credit leg, so its selection pass finds nothing and the scan is pure cost.
const EXTERNAL: i64 = 99;
/// The destination. It carries no balance bound, so it takes its credit leg and
/// reads nothing.
const SINK: i64 = 2;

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

/// A fresh SQLite file per benchmark, so one run never reads the state another
/// left. The path carries the process id, because two runs can overlap on a
/// developer machine.
fn db_url(tag: &str) -> String {
    let path = std::env::temp_dir().join(format!("kuatia-bench-{}-{tag}.db", std::process::id()));
    if path.exists() {
        std::fs::remove_file(&path).expect("clear the previous benchmark database");
    }
    format!("sqlite://{}?mode=rwc", path.display())
}

async fn open(tag: &str) -> (Arc<Ledger>, Arc<Asset>) {
    let ledger = Arc::new(
        Ledger::connect(&db_url(tag))
            .await
            .expect("open sqlite ledger")
            .with_projection_config(inert_projection()),
    );
    let usd = ledger.asset("USD", "$", 2).await.expect("register asset");
    ledger
        .create_account(Account::new(EXTERNAL))
        .await
        .expect("create external");
    ledger
        .create_account(Account::new(SINK))
        .await
        .expect("create sink");
    (ledger, usd)
}

fn fund(usd: &Arc<Asset>, reference: &str) -> Transfer {
    TransferBuilder::new()
        .transfer(EXTERNAL, SINK, (1i64, usd))
        .reference(reference)
        .build()
        .expect("build transfer")
}

fn sqlite_commit(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("sqlite");
    group.sample_size(20);

    let (ledger, usd) = rt.block_on(open("single"));
    let mut n = 0u64;
    group.bench_function("commit", |b| {
        b.iter_batched(
            || {
                n += 1;
                fund(&usd, &format!("sqlite-{n}"))
            },
            |transfer| rt.block_on(async { black_box(ledger.commit(transfer).await.unwrap()) }),
            BatchSize::SmallInput,
        );
    });

    group.throughput(Throughput::Elements(32));

    // A fresh ledger per iteration, and one iteration at a time. The payer
    // mints a debit leg per commit, so a ledger held across a run of this one
    // reaches thousands of legs: a late sample then does far more work than an
    // early one, and the estimate spans five times its own lower bound. The
    // setup is not timed, so the cost of opening the file and applying the
    // migrations stays out of the figure.
    group.bench_function("commit_in_a_loop/32", |b| {
        b.iter_batched(
            || {
                let (ledger, usd) = rt.block_on(open("loop"));
                let transfers = (0..32)
                    .map(|i| fund(&usd, &format!("sqlite-loop-{i}")))
                    .collect::<Vec<_>>();
                (ledger, transfers)
            },
            |(ledger, transfers)| {
                rt.block_on(async {
                    for t in transfers {
                        black_box(ledger.commit(t).await.unwrap());
                    }
                })
            },
            BatchSize::PerIteration,
        );
    });

    let (ledger, usd) = rt.block_on(open("all"));
    let mut n = 0u64;
    group.bench_function("commit_all/32", |b| {
        b.iter_batched(
            || {
                n += 1;
                (0..32)
                    .map(|i| fund(&usd, &format!("sqlite-all-{n}-{i}")))
                    .collect::<Vec<_>>()
            },
            |transfers| {
                rt.block_on(async { black_box(ledger.commit_all(&transfers).await.unwrap()) })
            },
            BatchSize::SmallInput,
        );
    });

    group.finish();
}

fn main() {
    let mut c = Criterion::default().configure_from_args();
    sqlite_commit(&mut c);
    c.final_summary();
}
