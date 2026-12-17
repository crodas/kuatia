# Performance

Every figure here measures a claim a record makes. A record that claims a cost and carries no figure is an assertion, and [ADR-0041](adr/0041-every-cost-claim-carries-a-figure.md) says that is not enough.

## The machine

A figure with no machine beside it is not a measurement.

| | |
|---|---|
| CPU | Apple M4 Max, 16 cores |
| OS | macOS 26.7.3 |
| Rust | 1.99.0, release profile |
| Date | 2026-12-17 |
| Kuatia | 0.4.0 |
| Money backing | `i64`, which is the default |
| Store | `InMemoryStore`, except the SQLite rows |
| SQLite | 3.51.0, a file in the system temporary directory |
| Runtime | tokio, single threaded |

Run them with:

```sh
cargo bench -p kuatia
cargo bench -p kuatia --bench durability --features sqlite
```

Each figure is the median of the criterion estimate. Take them as an order of magnitude and a shape, never as an absolute. A different disk moves the SQLite rows by more than any change in this library would.

## A commit

`InMemoryStore`, so no `fsync` and no disk. The figure is the engine: resolve, validate, and the per-envelope sequence.

| Benchmark | Median | What it measures |
|---|---|---|
| `commit/unguarded` | 8.3 µs | Neither account carries a balance bound, so the commit reads no posting and loads no balance |
| `commit/live_set/1` | 10.1 µs | The debit account forbids overdraft and holds one live posting |
| `commit/live_set/16` | 12.1 µs | The same, with sixteen |
| `commit/live_set/128` | 25.8 µs | The same, with one hundred and twenty-eight |
| `commit/live_set/1024` | 145.2 µs | The same, with one thousand and twenty-four |

The first row is the floor. Everything above it is the cost of a guard, and the guard is linear in the live set of the account it bounds. ADR-0026 says selection reads that set, and ADR-0016 says the balance guard sums it inside the transaction. Both are true, and both pay for the same scan.

A caller reads the last row as the reason compaction exists (ADR-0024). An account that gathers a posting per receipt pays for the whole set on every commit that touches it, and `compact` returns it to the first row.

## A batch

Thirty-two transfers, neither side bounded, so the figure is the transaction boundary and not a guard.

| Benchmark | Median | Per transfer |
|---|---|---|
| `batch/commit_in_a_loop/32` | 298.7 µs | 9.3 µs |
| `batch/commit_all/32` | 235.9 µs | 7.4 µs |
| `batch/commit_each/32` | 299.9 µs | 9.4 µs |
| `sqlite/commit` | 969.0 µs | 969.0 µs |
| `sqlite/commit_in_a_loop/32` | 33.5 ms | 1.05 ms |
| `sqlite/commit_all/32` | 12.3 ms | 0.38 ms |

In memory the atomic batch saves about a fifth, which is the per-transaction bookkeeping and nothing more. On a SQLite file it saves nearly two thirds, because thirty-two commits pay thirty-two `fsync` calls and one batch pays one. That is the claim ADR-0029 made, and this is the figure behind it.

`commit_each` costs what the loop costs, which is what ADR-0034 says it should: it is a loop with one outcome per input and no shared transaction.

The gap between `commit/unguarded` at 8.3 µs and `sqlite/commit` at 969 µs is the price of durability. It is about one hundred and twenty times the engine, so nothing in the pure core is the bottleneck on a persistent store.

## A read

| Benchmark | 1 posting | 16 | 128 | 1024 |
|---|---|---|---|---|
| `resolve` | 1.1 µs | 1.7 µs | 5.9 µs | 47.8 µs |
| `balance/exact` | 0.25 µs | 0.75 µs | 5.0 µs | 47.1 µs |
| `balance/cached` | 0.70 µs | 1.23 µs | 5.6 µs | 48.0 µs |
| `compact` | 0.77 µs | 17.8 µs | 90.1 µs | 689.9 µs |

`balance` costs more than `balance_exact` on a small set and the same on a large one. With no cache point the cached read folds the whole history anyway, and it pays one extra store read to find that no point exists. ADR-0013 claims the cache point keeps a read cheap, and these rows are the baseline that claim is measured from, not the claim itself.

`compact` is the dearest operation per posting, because it consumes the whole set and writes one posting in its place. A caller runs it once and then reads at the first column for as long as the account stays folded.

### A read is bounded by its account

The live postings of other accounts must cost a per-account read nothing. A balance bounds one account, so it has no business reading the postings of another.

| Benchmark | Median |
|---|---|
| `balance/other_accounts/0` | 253 ns |
| `balance/other_accounts/128` | 259 ns |
| `balance/other_accounts/1024` | 264 ns |

Flat, which is the point. Compare it with the `balance/exact` row above: a read that does scan 1024 live postings costs 47 µs, which is what this read cost before `InMemoryStore` gained a per-account index.

## The audit walk

| Benchmark | Median | Per transfer |
|---|---|---|
| `verify/64` | 94.9 µs | 1.5 µs |
| `verify/256` | 380.9 µs | 1.5 µs |
| `verify/1024` | 1.79 ms | 1.7 µs |

The walk is linear in the transfer log, at about 1.7 µs per record in memory. ADR-0038 says the cost grows with the ledger and gives no figure, and this is it. A log of ten million transfers is therefore about seventeen seconds of arithmetic, and the real cost against a database is the paging and not the arithmetic.

## What the measurement found

Three things, and the records predicted none of them.

**The event log was scanned on every commit.** `InMemoryStore` deduplicated an append by walking the whole event stream and formatting a dedup key per stored event. So a commit paid for every event the ledger ever recorded. A dedup index made the append constant, and the figures moved a long way: a batch of thirty-two fell from 646 µs to 299 µs, and a commit against a live set of 1024 fell from 996 µs to 145 µs. Every figure above is the fixed version.

**A per-account read scanned the whole live map.** The same store held every live posting in one map and filtered it, so a balance read of one account paid for every live posting in the store. A `(owner, asset)` index fixed it, and `balance/other_accounts` is the flat curve that shows it. The index is not free: a read on an account that owns most of the live set now follows a set of ids instead of walking one map, which costs about half as much again. That trade is right, because the case it loses is one account holding everything and the case it wins is a real ledger.

**The atomic batch buys little in memory.** The cost ADR-0029 amortises is the `fsync`, and memory has none. So `commit_all` is the right verb against a durable store and a near-neutral one in a test.

Both store defects were in the reference implementation and in neither backend's design. The SQL backend always had both indexes. That matters anyway, because the reference store is what every test, every example and every single-process embedding runs.
