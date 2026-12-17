# The audit walk

`ledger.verify()` reads the store and reports what it cannot reconcile. It is how the library's central claim, that it is auditable by construction, becomes something an operator can check rather than something the documents assert.

Every invariant is enforced when a row is written, and none was re-checked afterwards. So a row edited in the database, a hot index that drifted, or a cache point that no longer matches its own watermark each passed unnoticed. See [ADR-0038](adr/0038-the-audit-walk.md).

```rust
let report = ledger.verify().await?;
if report.is_clean() {
    println!("every record proves what it claimed");
} else {
    for finding in &report.findings {
        println!("{finding:?}");
    }
}
```

The walk repairs nothing. A finding is a fact about the store, and what to do about it is the operator's decision.

## The five checks

| # | Check | The claim it tests |
|---|---|---|
| 1 | Conservation, per transfer and per asset | The core safety invariant |
| 2 | The stored id is the hash of the stored bytes | [ADR-0018](adr/0018-public-api-vocabulary.md) |
| 3 | The live index and the transfer log agree in both directions | [ADR-0011](adr/0011-correctness-first-append-only-hot-indexes.md): the hot index is disposable |
| 4 | The newest cache point equals the fold up to its watermark | [ADR-0013](adr/0013-cached-balance-projection.md): correctness never depends on the cache |
| 5 | Each version chain is contiguous, and every snapshot pin names a real version | The append-only account model |

Check 3 reads both ways. Every live row must be a real posting that no committed envelope consumed, and every posting a transfer created must still be live unless a transfer consumed it. The second direction is what catches value removed from the index out of band, which is the shape a half-applied transaction would leave. It needs no extra read: a created posting's id is the transfer plus its position in the envelope, so the walk derives the whole created set from the log it already pages (ADR-0042).

A compaction passes check 1 like any other entry. It consumes a live set and creates their net, so the two sides agree, and it needs no exemption.

## What a finding means

| Finding | What happened |
|---|---|
| `Record { fault: ConservationViolation }` | An envelope created or destroyed value. The one thing the ledger exists to prevent |
| `Record { fault: IdMismatch }` | The record was edited after it was written |
| `Record { fault: UnknownCanonicalVersion }` | The row records no canonical version, so its id cannot be recomputed. Unverifiable, and not tampered |
| `Record { fault: ForeignCanonicalVersion }` | The row was written under a version this build does not hash with |
| `OrphanLivePosting` | A live row names a posting the immutable table does not hold |
| `SpentButStillLive` | A consumed posting is back in the live index, so it can be spent again |
| `MissingLivePosting` | A created posting is neither live nor consumed, so value left the ledger with no entry for it |
| `CachePointDrift` | A cached read answers differently from the live sum |
| `VersionChainBreak` | An account version was written outside the one transition path |
| `UnknownAccountSnapshot` | A transfer pinned a snapshot that matches no version of that account |

## The recompute trap

`CANONICAL_VERSION` is part of the hash preimage, and until migration 018 no column recorded which version wrote a row. A recompute under the current version therefore reports every transfer written under an older one as tampered. Version 6 arrived in the 0.4.0 cycle, so a ledger older than that would report a false finding on every row.

Migration 018 adds a nullable `canonical_version`. A row written from now on records the version that wrote it. A row already present stays `NULL`, because its real version cannot be recovered, and the walk calls it unverifiable rather than tampered.

## What the walk does not do

**It is point-in-time.** The transfer log pages by commit time, and a commit time is not unique. A commit that lands during the walk can be read twice or missed. Run it against a quiesced ledger when the answer must be exact.

**It walks the newest cache point only.** Every current read takes the closest point at or before now, which is that one. The older rows are not reached by any read.

**Its cost grows with the ledger.** It reads the whole transfer log, the whole live index and every account, and it holds every consumed posting id and every snapshot pin in memory while it runs. It is an administrative operation and not a request-path read, which is the exemption [ADR-0023](adr/0023-every-read-is-account-scoped.md) needs and ADR-0038 states.

A runnable walk is in `crates/kuatia/examples/verify.rs`:

```sh
cargo run -p kuatia --example verify
```

## What drives the walk

`crates/kuatia/tests/simulation.rs` fails one step of a commit transaction and then runs the walk. Every step of one commit is covered, and three points inside a batch, so the all-or-nothing claim of [ADR-0015](adr/0015-atomic-storage-commit.md) is asserted and not only argued. One test spends a live posting outside any commit, which shows the walk can fail (ADR-0042).

The walk is the oracle there, so a gap in the walk is a gap in that whole sweep. That is how the second direction of check 3 was found.
