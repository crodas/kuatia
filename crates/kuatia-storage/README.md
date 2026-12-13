# kuatia-storage

Storage abstraction for the kuatia ledger.

Defines the `Store` trait (composed of seven sub-traits), provides an
in-memory implementation for tests, and exports a `store_tests!` conformance
macro that any backend can use to validate its implementation.

## Sub-traits

| Trait | Purpose |
|-------|---------|
| `AccountStore` | Account creation and version reads |
| `PostingStore` | Posting reads and the live balance |
| `TransferStore` | Committed transfer reads and queries |
| `CommitStore` | The atomic commit boundary: `begin` returns the transaction, and `commit_envelope` / `commit_transition` are provided over it (ADR-0023, ADR-0036) |
| `EventStore` | Append-only ledger event log (idempotent on a per-transfer dedup key) |
| `BookStore` | Book (transfer policy scope) persistence |
| `BalanceProjectionStore` | Append-only balance cache points (ADR-0019) |

Every posting and account-version write goes through `CommitStore`, which
applies a whole transfer or a whole transition in one transaction and re-checks
double-spend, freeze/close, and the overdraft floor inside it. A backend has no
other way to change a posting, so no caller can leave half a transfer applied.

`Store` is a blanket trait: any type implementing the sub-traits is a `Store`.

## Conformance testing

```rust
use kuatia_storage::mem_store::InMemoryStore;

async fn new_store() -> InMemoryStore { InMemoryStore::new() }
kuatia_storage::store_tests!(new_store);
```

This generates a test for every Store method, run against any backend.
