# The audit walk, and the one read that crosses every account

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-16
* Targeted modules: `kuatia-core` (`verify`), `kuatia` (`ledger::verify`),
  `kuatia-storage` (`PostingStore::page_live_postings`, `TransferRecord`),
  `kuatia-storage-sql` (migration 018)
* Associated tickets/PRs: N/A

## Context and Problem Statement

Nothing checks that the ledger holds what it claims.

Every record in this directory asserts an invariant, and every one of them is
enforced when a row is written. None is re-checked afterwards. So a row edited
in the database, a hot index that drifted, or a cache point that no longer
matches its own watermark each pass unnoticed. For a library whose headline
claim is that it is auditable by construction, that is the absent feature.

The claims that nothing asserts, named by the record that makes them:

| Claim | Record |
|---|---|
| A transfer conserves value per asset | The core safety invariant |
| A stored id is the hash of its stored bytes | [ADR-0015](0015-public-api-vocabulary.md) |
| The live index is disposable and rebuildable | [ADR-0010](0010-correctness-first-append-only-hot-indexes.md) |
| Correctness never depends on the balance cache | [ADR-0011](0011-cached-balance-projection.md) |
| An account is append-only and its chain is contiguous | The account model |

TigerBeetle and Formance have no equivalent, so this is a lead rather than a
catch-up.

## Decision Drivers

* A check must reuse the arithmetic that writes the data. A second
  implementation of conservation would be a second thing to be wrong.
* A recompute must not report an honest row as tampered.
* The walk must page. A report that loads the ledger into memory is not a tool
  for the ledger it is most needed on.
* [ADR-0020](0020-every-read-is-account-scoped.md) forbids a read that crosses
  accounts. This walk crosses every account, so the exemption must be written
  down and not assumed.

## Considered Options

#### Option 1: Leave verification to the operator

**Pros:**

* Good, because an operator can write `SELECT` statements against the schema,
  which `doc/storage-schema.md` documents.

**Cons:**

* Bad, because the content address cannot be recomputed in SQL. Tamper
  evidence needs the canonical preimage, which only this code can build.
* Bad, because the claims live in records and the checks would live in
  somebody's private script.

#### Option 2: A walk that checks conservation and tamper evidence only

**Pros:**

* Good, because neither needs a new store read.

**Cons:**

* Bad, because it leaves the two claims most likely to rot unchecked. A hot
  index and a cache are derived data, and derived data is what drifts.

#### Option 3: A walk with all five checks

**Pros:**

* Good, because each check is tied to a record, and together they prove the
  whole claim.
* Good, because every check reuses an existing helper: `envelope_id`,
  `account_hash`, the tail fold of the cache, and `get_posting_states`.

**Cons:**

* Bad, because check 3 needs a read of the live index that no account bounds,
  which is the shape ADR-0020 exists to keep out.
* Bad, because it is the largest single feature in this cycle.

## Decision Outcome

Chosen option: "Option 3". `Ledger::verify` returns a `VerifyReport` holding
what it read and a `Vec<Finding>` of what it could not reconcile. It repairs
nothing: a finding is a fact about the store, and what to do about it is the
operator's decision.

The pure half is `kuatia_core::verify`, holding `check_conservation` and
`check_id` over a `RecordFault`. Both are pure, so a test reaches every branch
with no store, and a caller can run them over bytes recovered from a backup.

### The recompute trap, and migration 018

`CANONICAL_VERSION` is part of the hash preimage, and no column recorded which
version wrote a row. A recompute under the current version therefore reports
every transfer written under an older one as tampered. Version 6 arrived in the
0.4.0 cycle, so every row from before it would be a false finding, and a report
full of false findings is worse than no report.

Migration 018 adds a nullable `canonical_version` to `transfers`. Every row
written from now on records the version that wrote it. A row already present
stays `NULL`, because its real version cannot be recovered, and the walk reports
such a row as `UnknownCanonicalVersion`: unverifiable, and explicitly not
tampered. A default of 6 was rejected for asserting something false about a row
nobody can speak for.

`TransferRecord` gains `canonical_version: Option<u8>` to carry it, which breaks
a third-party store implementation that constructs the struct.

### The ADR-0020 exemption

ADR-0020 draws its line at "an aggregate over value", not at a read that
touches many rows, and its own table admits `query_transfers` with
`account: None` by name. The per-transfer conservation fold is inside one
envelope, so it is not the kind of aggregate the rule removed.

`PostingStore::page_live_postings` is the contested part. It pages the whole
live index with no account filter, and ADR-0020's cost argument is a measured
scan of exactly that table. The exemption is this: the walk is an
administrative operation whose cost the caller accepts, it is off the request
path, it folds no value across accounts, and it pages. It exists to assert the
claim ADR-0010 makes and nothing else may call it.

That paragraph is the reason this record exists. `trial_balance` was built and
removed because nothing stated where the line was. Without this, the next
reader deletes the walk for the same reason.

It pages by the posting id and not by a clock. An id is unique, so a page
boundary cannot repeat or skip a row.

### What the walk does not do

**It is point-in-time.** The transfer log pages by `(offset, limit)` ordered by
commit time, and a commit time is not unique. A commit that lands during the
walk can be read twice or missed. Run it against a quiesced ledger when the
answer must be exact. A stable cursor would need an ordering key the log does
not have, and [ADR-0030](0030-a-caller-supplied-commit-time.md) now lets a
caller set that time, which makes the clock less suitable rather than more.

**It walks the newest cache point only.** Every current read takes the closest
point at or before now, which is that one. Enumerating the older rows would
need a second unbounded read, for a row no read reaches.

**It holds two sets in memory.** Every consumed posting id and every account
snapshot pin, both gathered during the transfer walk, because checks 3 and 5
need them. That is bounded by the history and not by a page.

### Positive Consequences

* The library's central claim is testable by its own code, against a real
  database, by an operator.
* Each of the five records above gains an assertion, where before each was a
  sentence.

### Negative Consequences

* `TransferRecord` gained a field, which breaks a third-party backend.
* One trait method now reads the whole live index. It is exempted here, and an
  exemption is a thing a later reader can misread as permission for the next
  one.
* The walk is point-in-time, so a report from a live ledger is approximate in a
  way a reader must know about.

## Links

* Asserts the claims of
  [ADR-0010](0010-correctness-first-append-only-hot-indexes.md),
  [ADR-0011](0011-cached-balance-projection.md) and
  [ADR-0015](0015-public-api-vocabulary.md).
* Takes an exemption from
  [ADR-0020](0020-every-read-is-account-scoped.md).
* Reads the column that [ADR-0030](0030-a-caller-supplied-commit-time.md) makes
  less reliable as an ordering key.
