//! What the audit walk costs against the size of the transfer log.
//!
//! ADR-0031 says the cost grows with the ledger and gives no figure. An operator
//! who decides how often to run the walk needs that figure, because the walk is
//! the one operation in the library whose cost is unbounded by design.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{BenchmarkId, Criterion, Throughput};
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

/// Transfer-log sizes. The walk reads every record, so these are the figures
/// that say whether it is a minute or an hour on a real ledger.
const SIZES: [usize; 3] = [64, 256, 1024];

/// A ledger whose log holds `count` funding transfers.
async fn seeded(count: usize) -> Arc<Ledger> {
    let ledger =
        Arc::new(Ledger::new(InMemoryStore::new()).with_projection_config(inert_projection()));
    let usd = ledger.asset("USD", "$", 2).await.expect("register asset");
    ledger
        .create_account(Account::new(EXTERNAL))
        .await
        .expect("create external");
    ledger
        .create_account(Account::debit_must_not_exceed_credit(FLOORED))
        .await
        .expect("create floored");
    for i in 0..count {
        ledger
            .transfer(EXTERNAL, FLOORED, (1i64, &usd), format!("fund-{i}"))
            .await
            .expect("fund");
    }
    ledger
}

fn verify(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("verify");
    group.sample_size(10);
    for size in SIZES {
        group.throughput(Throughput::Elements(size as u64));
        let ledger = rt.block_on(seeded(size));
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |b, _| {
            b.iter(|| {
                rt.block_on(async {
                    let report = ledger.verify().await.unwrap();
                    assert!(report.is_clean(), "the fixture must verify clean");
                    black_box(report)
                })
            });
        });
    }
    group.finish();
}

fn main() {
    let mut c = Criterion::default().configure_from_args();
    verify(&mut c);
    c.final_summary();
}
