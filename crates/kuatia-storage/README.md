# kuatia-storage

Storage abstraction for the kuatia ledger.

Defines the `Store` trait, which seven sub-traits compose, and provides an
in-memory implementation for tests. It also exports the `store_tests!`
conformance macro, which any backend uses to validate its own implementation.

## Sub-traits

| Trait | Purpose |
|-------|---------|
| `AccountStore` | Account creation and version reads |
| `PostingStore` | Posting reads and the live balance |
| `TransferStore` | Committed transfer reads and queries |
| `CommitStore` | The atomic commit boundary: `begin` returns the transaction, and `commit_envelope` / `commit_transition` are provided over it (ADR-0015, ADR-0028) |
| `EventStore` | Append-only ledger event log (idempotent on a per-transfer dedup key) |
| `BookStore` | Book (transfer policy scope) persistence |
| `BalanceProjectionStore` | Append-only balance cache points (ADR-0013) |

Every posting and account-version write goes through `CommitStore`. It applies
a whole transfer or a whole transition in one transaction, and it re-checks
double-spend, freeze/close and the overdraft floor inside that transaction. A backend has no
other way to change a posting, so no caller can leave half a transfer applied.

`Store` is a blanket trait: any type implementing the sub-traits is a `Store`.

## Conformance tests

```rust
use kuatia_storage::mem_store::InMemoryStore;

async fn new_store() -> InMemoryStore { InMemoryStore::new() }
kuatia_storage::store_tests!(new_store);
```

This generates a test for every Store method, run against any backend.
