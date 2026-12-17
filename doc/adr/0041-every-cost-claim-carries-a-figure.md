# Every cost claim carries a figure

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-17
* Targeted modules: `kuatia` (`benches`), documentation (`doc/performance.md`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

Nothing in the tree measured anything. There was no `benches` directory, no
criterion dependency, and no number in any document.

Six records make a cost claim and none carries a figure:

| Record | The claim |
|---|---|
| [ADR-0013](0013-cached-balance-projection.md) | A cache point plus a folded tail keeps a balance read cheap |
| [ADR-0016](0016-native-money-columns.md) | The balance guard costs one exact aggregate over the live rows |
| [ADR-0024](0024-compaction-of-an-accounts-live-postings.md) | A compaction converges, and a bounded call keeps one transaction short |
| [ADR-0026](0026-mint-the-offset-for-an-unfloored-account.md) | A funding entry reads one account row and no postings |
| [ADR-0029](0029-an-atomic-batch-of-transfers.md) | A batch amortises a cost across its transfers |
| [ADR-0038](0038-the-audit-walk.md) | The cost of the walk grows with the ledger |

Each one was argued from the shape of the code, which is the right way to reach
a design and the wrong way to defend it afterwards. A reader comparing this
library against TigerBeetle asks for a number first, and the repository could
not answer.

## Decision Drivers

* A benchmark must point at a claim. A benchmark that measures something no
  record claims tells a reader nothing about whether the design holds.
* The figure must be reproducible from the repository, so the benchmark ships
  beside the code and not in a notebook.
* The state a benchmark measures must be stated and fixed. A ledger is
  append-only, so a benchmark that keeps committing into one store measures a
  cost that climbs while it measures.
* A number with no machine beside it is not a measurement.
* No figure belongs in a record. A record outlives the machine that produced
  the number, and a stale figure in an immutable document cannot be corrected.

## Considered Options

#### Option 1: Keep arguing the costs from the code

**Pros:**

* Good, because nothing can go stale.

**Cons:**

* Bad, because an argument from the code cannot find the cost the code did not
  intend. The first run of these benchmarks found two.

#### Option 2: One throughput number for the whole library

**Pros:**

* Good, because it is the number a comparison asks for.

**Cons:**

* Bad, because it depends on which account bounds are set, which store is
  behind it and how large the live sets are. A single figure hides every one
  of those, so it answers a comparison and informs no decision.

#### Option 3: One benchmark per cost claim, with the state as a parameter

**Pros:**

* Good, because a figure that moves names the record it falsifies.
* Good, because the parameter is the thing a caller controls. A reader sees
  what a live set of a thousand postings costs and decides whether to compact.

**Cons:**

* Bad, because a per-iteration fixture is dear. The commit benchmarks rebuild a
  whole ledger per measured iteration, so the suite takes minutes rather than
  seconds.

## Decision Outcome

Chosen option: Option 3. Four benchmark targets in `crates/kuatia/benches`, with
criterion and `harness = false`:

| Target | The claims it tests |
|---|---|
| `commit` | ADR-0016, ADR-0026, ADR-0029, ADR-0034 |
| `reads` | ADR-0013, ADR-0024, ADR-0026 |
| `audit` | ADR-0038 |
| `durability` | ADR-0015 and ADR-0029, against a SQLite file |

The figures live in `doc/performance.md` and nowhere else. That file names the
machine, the Rust version, the store and the money backing beside them. A record
links to it and never quotes it, so a figure can be corrected without an edit to
an immutable document.

Every fixture starts from a fresh ledger of a stated size, and each measured
iteration commits once. That is what makes the figures comparable across sizes,
and it is dear.

### What the first run found

The measurement earned its place immediately, which is the strongest argument
for the decision.

**`InMemoryStore` scanned its whole event log on every commit.** The append
deduplicates on a key, and it found that key by walking the stream and
formatting a key per stored event. So a commit paid for every event the ledger
ever recorded. A dedup index made the append constant and moved the figures by
more than half.

**`InMemoryStore` scanned its whole live map on every per-account read.** It
held every live posting in one map and filtered it, so a balance read of one
account paid for every live posting in the store, and the balance guard inside a
commit paid the same. A `(owner, asset)` index fixed it.

**The atomic batch buys little in memory.** `commit_all` of thirty-two transfers
saves about a fifth against a loop in memory, and nearly two thirds against the
same loop on a SQLite file. The cost ADR-0029 amortises is the `fsync`, and
memory has none. The record implied a general saving, and the general saving is
not there.

Both store defects were in the reference implementation and in neither backend's
design. The SQL backend always had both indexes. They are recorded here because
the reference store is what every test, every example and every single-process
embedding runs, and because no amount of reading the records would have found
either one.

### Positive Consequences

* A record that claims a cost can be checked against a figure.
* A regression in the commit path shows up as a figure that moved, which no test
  reports today.
* The resolve figure decides recommended future ADR 5, which proposes moving the
  posting selection into SQL.

### Negative Consequences

* The suite is slow, because a per-iteration fixture rebuilds a ledger. It is
  not a gate, so it runs when someone asks it to and no CI job runs it.
* `doc/performance.md` goes stale on its own. It carries a date and a machine,
  so a reader can tell how stale, and nothing in the build refreshes it.
* Four criterion targets add a dev-dependency to `kuatia`, which is the crate an
  application depends on. It is a dev-dependency, so no published build carries
  it.

## Links

* Measures [ADR-0013](0013-cached-balance-projection.md),
  [ADR-0016](0016-native-money-columns.md),
  [ADR-0024](0024-compaction-of-an-accounts-live-postings.md),
  [ADR-0026](0026-mint-the-offset-for-an-unfloored-account.md),
  [ADR-0029](0029-an-atomic-batch-of-transfers.md) and
  [ADR-0038](0038-the-audit-walk.md)
