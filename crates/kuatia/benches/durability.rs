//! What durability costs. The same commits as `commit.rs`, against a SQLite
//! file instead of memory.
//!
//! One commit is one store transaction (ADR-0015), so a file-backed store pays
//! one `fsync` per commit. `commit_all` pays one for the whole batch. That
//! difference is the reason the atomic batch verb exists, and nothing measured
//! it.
//!
//! Neither account here carries a balance bound, so no commit loads a balance
//! or reads a posting. What is left is the write path and the `fsync`, which is
//! the one cost memory cannot show.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, Throughput};
use kuatia::ledger::ProjectionConfig;
use kuatia::prelude::*;

/// The payer, which permits overdraft so it mints what it owes and reads no
/// postings (ADR-0026).
const EXTERNAL: i64 = 99;
/// The destination. It carries no balance bound, so no commit here loads a
/// balance or reads a posting. The figure is then the write path alone, which
/// is what this file exists to measure.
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

    let (ledger, usd) = rt.block_on(open("loop"));
    let mut n = 0u64;
    group.bench_function("commit_in_a_loop/32", |b| {
        b.iter_batched(
            || {
                n += 1;
                (0..32)
                    .map(|i| fund(&usd, &format!("sqlite-loop-{n}-{i}")))
                    .collect::<Vec<_>>()
            },
            |transfers| {
                rt.block_on(async {
                    for t in transfers {
                        black_box(ledger.commit(t).await.unwrap());
                    }
                })
            },
            BatchSize::SmallInput,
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
