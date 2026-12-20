# kuatia-core

Pure, sans-IO decision logic for the kuatia ledger.

No async runtime, no IO, near-zero dependencies. Deterministic and testable
with golden vectors. Depends only on `kuatia-types` and `sha2`.

## Modules

| Module | Purpose |
|--------|---------|
| `validate` | `validate_and_plan()`: the single entry point for all invariant checks |
| `hash` | Double-SHA256, content-addressed transfer IDs, account snapshot hashing |
| `posting_resolution` | Turns movements into postings. Every account covers its net from the legs it holds, largest first, and only what the legs leave uncovered is minted or refused (ADR-0034). `side_to_consume` names the side, and the store answers the covering prefix of it (ADR-0037) |
| `batch` | The overlay that lets a leg of a batch resolve against what an earlier leg created |
| `compaction` | Folds the live set of one `(account, asset)` into one posting of its net sum |
| `conservation` | Whether an envelope creates or destroys value, in two steps per asset. The commit path and the audit walk both ask it here |
| `totals` | The gross debit and credit of an envelope, per account, which conservation cannot report |
| `verify` | The pure checks of the audit walk: it asks `conservation` and recomputes the id of one stored record (ADR-0031) |

## Validation invariants

`validate_and_plan()` checks, in order:

1. Non-empty transfer, and no more created postings than a posting index can name
2. No duplicate consumed posting ids
3. Every consumed posting exists in the immutable record. Liveness is re-checked inside the commit transaction, and not here
4. Every referenced account exists, and is neither frozen nor closed
5. Account snapshot pinning (OCC)
6. Book policy, when a book is loaded: the referenced assets, accounts and flags are allowed
7. Per-asset conservation, in two steps: cancel the created legs that offset each other, then sum both sides and compare them as amounts
8. A created leg lands only on an account that may create that side, which is the whole of both balance bounds. A magnitude needs no check, because an amount carries its direction and its magnitude is never negative (ADR-0035)

Returns a `Plan` on success, or a `ValidationError` describing the violation.
