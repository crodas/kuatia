# kuatia-core

Pure, sans-IO decision logic for the kuatia ledger.

No async runtime, no IO, near-zero dependencies. Deterministic and testable
with golden vectors. Depends only on `kuatia-types` and `sha2`.

## Modules

| Module | Purpose |
|--------|---------|
| `validate` | `validate_and_plan()`: the single entry point for all invariant checks |
| `hash` | Double-SHA256, content-addressed transfer IDs, account snapshot hashing |
| `posting_resolution` | Turns movements into postings. An account that forbids overdraft has its live credit postings selected largest-first. One that permits overdraft gets a debit leg for the whole debit, and consumes nothing (ADR-0026) |
| `batch` | The overlay that lets a leg of a batch resolve against what an earlier leg created |
| `compaction` | Folds the live set of one `(account, asset)` into one posting of its net sum |
| `totals` | The gross debit and credit of an envelope, per account, which conservation cannot report |
| `verify` | The pure checks of the audit walk: conservation and the recomputed id of one stored record (ADR-0038) |

## Validation invariants

`validate_and_plan()` checks, in order:

1. Non-empty transfer, and no more created postings than a posting index can name
2. No duplicate consumed posting ids
3. Every consumed posting exists in the immutable record. Liveness is re-checked inside the commit transaction, and not here
4. Every referenced account exists, and is neither frozen nor closed
5. Account snapshot pinning (OCC)
6. Book policy, when a book is loaded: the referenced assets, accounts and flags are allowed
7. Per-asset conservation: `sum(consumed) == sum(created)`
8. A created magnitude is never negative. A debit leg is forbidden only on an account with `DEBIT_MUST_NOT_EXCEED_CREDIT`, and allowed on one that permits overdraft
9. Balance bounds: `>= 0` with the floor, `<= 0` with the ceiling, and exactly `0` with the clearing rule

Returns a `Plan` on success, or a `ValidationError` describing the violation.
