# Performance

Every figure here measures a claim a record makes. A record that claims a cost and carries no figure is an assertion, and that is not enough. So every cost claim in `doc/adr/` points at a benchmark here, and every benchmark in `crates/kuatia/benches` points back at the claim it measures.

## The machine

A figure with no machine beside it is not a measurement.

| | |
|---|---|
| CPU | Apple M4 Max, 16 cores |
| OS | macOS 26.7.3 |
| Rust | 1.99.0, release profile |
| Date | 2026-12-19 |
| Kuatia | 0.5.0 |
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

The `master` column is a separate checkout of the trunk, measured in the same session and on the same machine, one benchmark at a time so that neither run competes with the other for a core. The in-memory rows ran with `--quick`, and two runs of each agree to about one percent. The SQLite rows ran with the full sample count, because `--quick` moved them by up to thirty percent between two runs of the same code.

## A commit

`InMemoryStore`, so no `fsync` and no disk. The figure is the engine: resolve, validate, and the per-envelope sequence.

The control column is `master`, measured in the same session. It is the release before the leg rule (ADR-0034), the covering prefix (ADR-0037) and the selection index.

| Benchmark | Median | On `master` | What it measures |
|---|---|---|---|
| `commit/unguarded` | 8.00 µs | 8.40 µs | Neither account carries a balance bound |
| `commit/live_set/1` | 9.06 µs | 10.07 µs | The debit account forbids overdraft and holds one live posting |
| `commit/live_set/16` | 9.27 µs | 11.42 µs | The same, with sixteen |
| `commit/live_set/128` | 14.09 µs | 23.12 µs | The same, with one hundred and twenty-eight |
| `commit/live_set/1024` | 52.29 µs | 135.10 µs | The same, with one thousand and twenty-four |

The first row is the floor. Everything above it is what the account the entry draws on pays to prove what it holds.

It used to pay twice. The minted offset had selection read the whole live set, and the balance guard summed it again inside the transaction. ADR-0034 deleted the second read, and ADR-0037 narrowed the first one to the legs selection can consume, so the last row falls from 135.10 µs to 52.29 µs.

A caller still reads that row as the reason compaction exists (ADR-0021). An account that gathers a posting per receipt pays for its own set on every commit that touches it, and `compact` returns it to the first row.

## A batch

Thirty-two transfers, neither side bounded, so the figure is the transaction boundary and not a guard.

| Benchmark | Median | On `master` | Per transfer |
|---|---|---|---|
| `batch/commit_in_a_loop/32` | 302.09 µs | 297.68 µs | 9.4 µs |
| `batch/commit_all/32` | 237.37 µs | 237.47 µs | 7.4 µs |
| `batch/commit_each/32` | 296.92 µs | 294.71 µs | 9.3 µs |

In memory the atomic batch saves about a quarter, which is the per-transaction bookkeeping and nothing more. `commit_each` costs what the loop costs, which is what ADR-0027 says it should: it is a loop with one outcome per input and no shared transaction.

Neither side of the book is bounded in this fixture, so no account selects and the whole branch moves none of these three rows. They sit within one percent of `master`, which is the noise of the measurement.

### The SQLite rows

These rows are the write path against a file, so the figure is dominated by the `fsync`. The fixture is one ledger reused for every iteration, with compaction switched off. The payer permits overdraft and holds no credit leg, so it mints its whole debit on every commit, and its live set grows by one debit leg each time and never shrinks.

That fixture is the worst case for selection on purpose. ADR-0034 has the payer select before it mints, and selection filters to the credit legs it may consume and finds none. So the middle column below is what the branch cost while the read was narrowed (ADR-0037) and nothing ordered the rows for it: the engine sorted the whole bucket in a temporary B-tree and the `LIMIT` stopped nothing.

| Benchmark | On `master` | Narrowed read, no index | Here |
|---|---|---|---|
| `sqlite/commit` | 1.008 ms | 1.74 ms | 1.019 ms |
| `sqlite/commit_all/32` | 13.23 ms | 60.54 ms | 12.29 ms |
| `sqlite/commit_in_a_loop/32` | 21.4 ms | not comparable | 20.6 ms and 22.2 ms |

The middle column is from the session of 2026-12-18 and the two outer columns are from 2026-12-19. Only the outer pair is a like-for-like comparison.

Migration 019 is where the index arrived, and migration 021 is the same index over the magnitude and direction columns that replaced the signed one (ADR-0038). The index carries the side and the magnitude, so the read seeks the first leg of the side and the limit stops the walk. That is what returned the middle column to the right of the table.

What the index bought shows in `commit_all` and not in `commit`. A single commit is one `fsync` and the sort was never the larger half of it, so the two outer columns of that row are one percent apart and the branch moves it by nothing a reader should act on. A batch of thirty-two is one `fsync` for thirty-two commits, so the sort is what is left to see: the row is seven percent under `master`, and the write cost of a second index on the live set is already inside that figure, because every commit of this fixture writes to the live set.

#### `sqlite/commit_in_a_loop/32` had to be re-fixtured

The last row measures a different quantity from the figure an earlier session recorded for it, and that earlier figure should not be read.

The fixture held one ledger for the whole run, and that loop commits thirty-two transfers per iteration. The payer mints a debit leg per commit, so the live set reached several thousand legs, a late sample did far more work than an early one, and the benchmark measured no fixed quantity. Criterion reported the spread rather than hiding it: `[31.0 ms 71.7 ms 157.7 ms]` on `master` against `[32.7 ms 75.7 ms 163.5 ms]` here, where the three figures are the lower bound, the median and the upper bound of one estimate. More samples made it worse, which is the signature of a fixture that is not stationary.

The benchmark opens a fresh ledger per iteration now, one iteration at a time, so every sample commits thirty-two transfers against a live set that starts empty and reaches thirty-two. The setup is not timed, so the cost of the file and the migrations stays out of the figure. The spread fell from five times the lower bound to about four percent of it.

The two outer columns of that row come from the same fixture, which is why the row is back. `master` had to be patched with it to produce a figure at all, because its own fixture cannot answer this question either. Two runs here gave 20.6 ms and 22.2 ms against 21.4 ms there, so the branch moves the row by nothing, which is what the `sqlite/commit` row above already said.

The other two rows keep one ledger. They grow the set by one leg an iteration rather than thirty-two, and two runs of each agree to about one percent, so the growth sits inside the figure rather than swamping it.

## A read

| Benchmark | 1 posting | 16 | 128 | 1024 |
|---|---|---|---|---|
| `resolve` | 1.28 µs | 1.63 µs | 5.26 µs | 39.52 µs |
| `balance/exact` | 0.21 µs | 0.53 µs | 2.50 µs | 19.86 µs |
| `balance/cached` | 0.66 µs | 0.98 µs | 2.96 µs | 20.31 µs |
| `compact` | 0.82 µs | 15.85 µs | 78.64 µs | 588.30 µs |

The same four on `master`:

| Benchmark | 1 posting | 16 | 128 | 1024 |
|---|---|---|---|---|
| `resolve` | 1.08 µs | 1.65 µs | 5.98 µs | 47.44 µs |
| `balance/exact` | 0.28 µs | 0.73 µs | 4.97 µs | 48.03 µs |
| `balance/cached` | 0.72 µs | 1.18 µs | 5.53 µs | 49.54 µs |
| `compact` | 0.79 µs | 18.16 µs | 87.29 µs | 676.00 µs |

A balance read is the row that moved most: it is about half the cost over 128 live postings and about two fifths over 1024, on both surfaces. That is the set-shaped store read of ADR-0036, and not the index that `balance/other_accounts` below is about. On `master` a balance called `get_postings_by_account`, which answers an owned `Vec<Posting>`, so folding a live set of 1024 cloned 1024 postings first. The set form folds what the live index already holds and clones none of them.

A compaction is a tenth to an eighth cheaper over every set but the smallest. It still reads its whole set as owned postings, so that figure is not the same saving and this measurement does not say where it comes from.

`balance` costs more than `balance_exact` on a small set and the same on a large one. With no cache point the cached read folds the whole history anyway, and it pays one extra store read to find that no point exists. ADR-0011 claims the cache point keeps a read cheap, and these rows are the baseline that claim is measured from, not the claim itself.

`compact` is the dearest operation per posting, because it consumes the whole set and writes one posting in its place. A caller runs it once and then reads at the first column for as long as the account stays folded.

### A read is bounded by its account

The live postings of other accounts must cost a per-account read nothing. A balance bounds one account, so it has no business reading the postings of another.

| Benchmark | Median | On `master` |
|---|---|---|
| `balance/other_accounts/0` | 216 ns | 253 ns |
| `balance/other_accounts/128` | 216 ns | 252 ns |
| `balance/other_accounts/1024` | 218 ns | 252 ns |

Flat on both sides, which is the point. Compare it with the `balance/exact` row above: a read that does fold 1024 live postings costs 19.86 µs, which is about what this read cost before `InMemoryStore` gained a per-account index. That index is on `master` as well, so this table is not what the branch bought. It is here because the property is worth re-checking whenever the read path moves.

`resolve` is no longer the control for the commit table, because it moved too: 47.44 µs on `master` against 39.52 µs here, over a set of 1024. ADR-0034 took the guard out of the commit, and ADR-0037 took most of the set out of the read, so the 83 µs that left `commit/live_set/1024` comes from both.

Over a single leg resolve costs 1.28 µs against 1.08 µs, which is 18 percent more. ADR-0037 recorded that cost as about 7 percent, and it has grown since: the cover and the array of magnitudes are built whatever the size of the set, and an `Amount` is 24 bytes where it was 16. A direction is a field now (ADR-0035), and one byte plus its padding is 8 on this target, so every amount a resolve moves or clones copies half as much again and a `Posting` goes from 72 bytes to 80. Over a set of 1024 that cost is invisible beside what the narrowed read saves, and over a single leg there is nothing for it to hide behind.

The 16 bytes are not recoverable without putting the direction back in the sign of the value, which is the convention ADR-0035 removed. Two runs of the pair agree to within a tenth of a percent, so the figure is the shape of the type and not the noise of the machine.

## The audit walk

| Benchmark | Median | On `master` | Per transfer |
|---|---|---|---|
| `verify/64` | 107.21 µs | 105.43 µs | 1.7 µs |
| `verify/256` | 412.76 µs | 418.97 µs | 1.6 µs |
| `verify/1024` | 2.00 ms | 2.00 ms | 2.0 µs |

The walk is linear in the transfer log, at about 1.7 µs per record in memory. ADR-0031 says the cost grows with the ledger and gives no figure, and this is it. A log of ten million transfers is therefore about seventeen seconds of arithmetic, and the real cost against a database is the paging and not the arithmetic.

The branch moves none of these three rows, in either direction, by more than the noise. The walk recomputes a content address per transfer, and the preimage did not change (ADR-0035).

## What the measurement found

Eight things, and the records predicted none of them.

**A direction as a field costs 8 bytes and 18 percent of a one-leg resolve.** An `Amount` is 24 bytes where it was 16, because a `Direction` is one byte and the alignment of the two fields beside it rounds that to 8. A `Posting` follows, from 72 bytes to 80. Nothing that folds a set notices, and `resolve/1` does: 1.28 µs against 1.08 µs, reproduced to within a tenth of a percent over two runs. ADR-0037 recorded that row as about 7 percent dearer than `master` and it is 18 percent now. The 8 bytes come back only by putting the direction into the sign of the value, which is the convention ADR-0035 exists to remove, so the figure is a price and not a defect.

**One benchmark measured nothing.** `sqlite/commit_in_a_loop/32` ran against a fixture that grows its own live set, so a late sample did far more work than an early one. With the full sample count the estimate spanned `[31.0 ms 71.7 ms 157.7 ms]`, and it spanned the same range on `master`. An earlier session recorded a single figure for that row as though it were stable. More samples made it worse, which is how a fixture that is not stationary announces itself. A fresh ledger per iteration fixed it, and the spread fell to about four percent.

**The event log was scanned on every commit.** `InMemoryStore` deduplicated an append by walking the whole event stream and formatting a dedup key per stored event. So a commit paid for every event the ledger ever recorded. A dedup index made the append constant, and the figures moved a long way: a batch of thirty-two fell from 646 µs to 299 µs, and a commit against a live set of 1024 fell from 996 µs to 145 µs. Every figure above is the fixed version.

**A per-account read scanned the whole live map.** The same store held every live posting in one map and filtered it, so a balance read of one account paid for every live posting in the store. A `(owner, asset)` index fixed it, and `balance/other_accounts` is the flat curve that shows it. The index is not free: a read on an account that owns most of the live set now follows a set of ids instead of walking one map, which costs about half as much again. That trade is right, because the case it loses is one account holding everything and the case it wins is a real ledger.

**The atomic batch buys little in memory.** The cost ADR-0024 amortises is the `fsync`, and memory has none. So `commit_all` is the right verb against a durable store and a near-neutral one in a test.

**Selection costs most where it proves least.** An account that permits overdraft may mint whatever it owes, so its selection pass is an optimisation and never a proof: it nets the account's own set down when there is something to net. The boundary account is the case where there is not. It holds debit legs only, so the scan returned nothing usable, and that set is the one that grows with the whole ledger. The middle column of the SQLite table is what that cost when compaction is off. ADR-0037 narrowed the read to the side selection can consume, which is the option the minted offset rejected for a reason the leg rule removed.

**A narrow read still needs an index.** Narrowing the read moved the sort and did not remove it: `idx_live_owner` carried no amount, so the engine matched the account bucket and sorted the whole bucket in a temporary B-tree, and the `LIMIT` stopped nothing. In memory the narrowing showed as a clear gain and against a file it showed as a loss of five times, which is the shape of a cost that lives in the query plan and not in the algorithm. Migration 019 adds the amount to the index and the rows come back past `master`. The wider index that carries the tie-break columns as well was measured and not taken: the credit side then needs no sort at all, and `transfer_id` is a 64-character hex `TEXT`, so the entry more than doubles on the hottest write table in the schema for the sort of a tie group.

**A round trip against a local file is a file read.** One commit used to read the same accounts three times, and collapsing that to one moved a durable commit from 7.11 ms to 6.55 ms. Every other figure sat inside the noise, including the atomic batch. That is the honest result and it understates the claim: the cost ADR-0036 is about is a round trip against a database over a network, which nothing in this tree can measure. So three tests in `crates/kuatia/tests/simulation.rs` count the reads a commit makes instead of timing them, which is the only way to assert the property at all.

Both store defects were in the reference implementation and in neither backend's design. The SQL backend always had both indexes. That matters anyway, because the reference store is what every test, every example and every single-process embedding runs.
