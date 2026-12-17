# Architecture Decision Records

The significant, hard-to-reverse design decisions for Kuatia. They are here so
that the *why* survives.

A new record follows [`template.md`](template.md), in the MADR style. The
sections are context, then drivers, then the considered options with their pros
and cons, then the decision outcome, then the consequences, then the links.

The numbers run in sequence. Nobody edits a record to reverse a decision.
Instead a new record supersedes it. The next free number is 0041.

## Index

| ADR | Title | Status | Summary |
|-----|-------|--------|---------|
| [0001](0001-intent-api-movements-vs-envelopes.md) | Intent API: movements vs. envelopes | accepted | Callers express `Movement`/`Transfer` intent; `resolve()` produces the concrete `Envelope`. UTXO mechanics stay internal; idempotency keys on the resolved id. |
| [0002](0002-reversal-via-compensating-transfers.md) | Reversal via compensating transfers | accepted | Undo is an inverse envelope committed through the normal path, and never a deletion or a mutation. That keeps the audit log append-only. |
| [0003](0003-conformance-tested-storage.md) | Conformance-tested storage | accepted (amended by 0017) | One `store_tests!` suite every backend must pass, with `InMemoryStore` as the executable reference. Amended by 0017: the suite seeds its state through the atomic commit, so a backend's run exercises the path production takes. |
| [0004](0004-monetary-representation-integer-minor-units.md) | Monetary amounts as integer minor units | accepted | `Cent` is an `i64` newtype of minor units with only checked arithmetic; scale lives in the presentation-only `Amount`, not on the stored value or asset. Makes the signed-posting model's conservation exact. |
| [0005](0005-event-stream-vs-transfer-log.md) | Derived event stream vs. transfer log | accepted | A secondary append-only `EventStore` feed (outbox-style) for transfer + account-lifecycle events; transfer log stays authoritative. `append_event` is idempotent on a content key, a scoped exception to the dumb-storage saga recovery. |
| [0006](0006-swappable-money-backing.md) | Swappable integer backing for money, default i64 | accepted (storage clause superseded by 0016) | `Cent` moves to a `kuatia-money` crate over a `CentBacking` trait; the i64↔i128 width is a cargo feature, hidden from the API. Refines 0004. Text storage superseded by 0016, which makes the amount columns backend-native. |
| [0007](0007-subaccounts.md) | Subaccount dimension on account identity | accepted | Account identity gains a subaccount dimension (used for per-destination inflight holding subaccounts). |
| [0008](0008-journaling-model.md) | Journaling model: transfer as journal entry | accepted | A committed `Transfer`/`Envelope` is a (compound) journal entry; the transfer log is the accounting journal; `Book` is a policy scope, not the journal. Frames the signed-posting model/0005/0010 in accounting terms. |
| [0009](0009-inflight-holds-via-holding-accounts.md) | Inflight holds via per-destination holding accounts | accepted | A hold is a subaccount of its destination. A commit routes funds through the holding subaccount, so pending value stays visible until settle or cancel. |
| [0010](0010-fixed-width-account-code.md) | Fixed-width 20-character account code | accepted | The IBAN-style code becomes a fixed 20 chars: an 18-char body plus 2 trailing check digits, in five groups of four. It packs the id (63 bits) and the subaccount (30 bits) into one permuted value. Presentation-only; caps the subaccount at `SUB_BITS`. Supersedes the code section of 0007. |
| [0011](0011-correctness-first-append-only-hot-indexes.md) | Correctness-first storage: append-only value tables, disposable hot indexes | accepted | The principle: a value or audit table (`postings`, `accounts`) is a strictly append-only source of truth. A disposable hot table (`active_postings`, `reserved_postings`, `account_head`) indexes the live subset by `INSERT` and `DELETE` alone, and it is rebuildable. Correctness first; no `UPDATE` anywhere, enforceable by DB grants. Generalizes the active and reserved index tables (hot tables now hold full row copies). |
| [0012](0012-single-debit-must-not-exceed-credit-flag.md) | Collapse account policy into a single debit-must-not-exceed-credit flag | accepted (gap closed by 0027) | The `AccountPolicy` enum is removed; the only per-account balance constraint is the `AccountFlags` bit `DEBIT_MUST_NOT_EXCEED_CREDIT`. Overdraft is allowed by default (unbounded); the flag forbids a negative balance and negative postings. Credit-line floors become an application concern. Supersedes the `AccountPolicy` enum. |
| [0013](0013-cached-balance-projection.md) | Cached balance projection via append-only cache points | accepted | Append-only `balance_projection` cache points (id, watermark, balance). A read takes the closest one at or before `now`, then folds the tail of committed movements since its commit-time watermark (grace Δ). Correctness never depends on the cache (equals the live sum at rest). Cache points are appended lazily on read once N credits/debits accrue (configurable); no per-commit hook, no lease, no background loop. |
| [0014](0014-commit-safety-map.md) | The commit-safety invariant and where each part is enforced | accepted (amended by 0015) | Maps each safety property (conservation, double-spend, floor, freeze/close, snapshot) to the layer that enforces it. Amended by 0015: the double-spend, floor, and freeze/close guards now live in the store's atomic `commit_envelope`. |
| [0015](0015-atomic-storage-commit.md) | Atomic storage commit, and the end of the write-ahead saga and `legend` | accepted | The store commits a whole transfer (and a whole account transition) in one transaction. It re-checks double-spend, floor, and freeze/close inside it. Removes the reservation two-step, write-ahead recovery, `SagaStore`, and `legend`. Supersedes the dumb-storage saga recovery and the write-ahead account transition; refines the saga commit pipeline; amends 0014. |
| [0016](0016-native-money-columns.md) | Native money columns, and exact summation in the database | accepted | Amount columns become `NUMERIC(39,0)` on PostgreSQL and a 16-byte order-preserving `BLOB` on SQLite, stored at full i128 width whatever the backing. The database can now sum them, exactly: plain `SUM()` on Postgres, a registered `kuatia_i128_sum` aggregate on SQLite. Supersedes 0006's text storage; amends 0004 and 0015. |
| [0017](0017-one-live-set-no-reservations.md) | One live set: retire the reservation protocol and the saga-era store primitives | accepted | A posting is live or spent, with nothing in between. `PostingState` loses `Reserved`, `PostingFilter` loses `Active`, and `ReservationId`/`TransitionId` go. The six single-update write primitives are removed, so the atomic commit is the store's only posting write. Migration 012 drops `live_postings.reservation`. Follows 0015; supersedes the reservation protocol; amends 0003. |
| [0018](0018-public-api-vocabulary.md) | Let the public API speak the caller's vocabulary | accepted | Four shapes left over from earlier designs leave the surface. They are the `Arc<Ledger>` every commit needed and never used, and `TransferBuilder`'s duplicate `_ref` methods. The other two are the `Envelope` spelling in `EnvelopeId`/`EnvelopeRecord` (now `TransferId`/`TransferRecord`), and the four-way balance surface. `compute_balance` becomes `balance_exact`, and cache maintenance moves to `Ledger::projection()`. Nothing stored changes. Follows 0017; supersedes 0007's builder clause. |
| [0019](0019-value-date-separate-from-commit-time.md) | Value date, separate from commit time and inside the content address | accepted | An entry can be booked one day and take effect another. `ValueDate` is a calendar day on `Transfer` and `Envelope`, inside the content address. So two entries that differ only in the day they take effect are two transfers. `created_at` keeps its single meaning as the commit clock the balance cache folds against. Migration 013 adds a filterable column, and `TransferQuery` gains its own window. Bumps `CANONICAL_VERSION`. Follows 0018; constrained by 0013. |
| [0020](0020-amount-carries-its-asset.md) | An amount carries its asset, and the ledger owns the asset registry | accepted | `Amount { asset: Arc<Asset>, value: Cent }` is what the public API takes and returns, so two assets cannot be added by a caller holding two balances. A registered `Asset` carries the precision a written amount parses at, which retires ADR-0004's accepted gap; its old presentation-only `Amount` becomes `Scale`. `Arc<Asset>` stops at the public surface, so nothing stored and no content address moves. Refines 0004; follows 0018. |
| [0021](0021-stored-amounts-and-a-closed-money-surface.md) | Stored amounts, and a public surface that never names `Cent` | accepted | An amount's serialized form carries its asset, so `Movement`, `Posting`, `NewPosting` and `BalanceProjection` each hold one amount and decode with no registry. The content address still hashes the asset id and the value, proved by a golden vector. The column tables keep the integer and the id for ADR-0016's sums and left-join the registry to rebuild an amount. `Cent` leaves the public surface entirely, reachable only through `kuatia_types::internals`. Supersedes 0020's point 3. |
| [0022](0022-assets-named-by-code.md) | An asset is named by its code, and the ledger mints its id | accepted | `ledger.asset("EUR", "€", 2)` registers on first sight and returns the handle, so a caller states the code, symbol and precision and never invents an id. A code is unique (migration 015) and one registered at another precision is refused rather than resolved. Supersedes ADR-0020's caller-supplied-id clause. |
| [0023](0023-every-read-is-account-scoped.md) | Every read is account scoped: no aggregate crosses accounts | accepted | No read folds value across accounts, so every read keeps a shard key and a cost bounded by one account. `Ledger::trial_balance` and `PostingStore::live_balances` are removed before they were ever published; cross-account reporting belongs off the event stream. Row enumerations and registry reads are unaffected. |
| [0024](0024-compaction-of-an-accounts-live-postings.md) | Compaction: fold an account's live postings into one | accepted | `Ledger::compact(account, asset)` consumes the live set of one `(account, asset)` and creates one posting of its net sum, as an ordinary entry through the one commit path. It is balance neutral, so no read changes its answer. An account that permits overdraft grew by a posting per deposit and per withdrawal, because selection never consumes a negative posting. Netting inside `resolve` is rejected: it would make concurrent deposits race on the double-spend guard. The lazy trigger is the background task ADR-0013 already spawns from a read. Refines the signed-posting model, amends 0013. |
| [0025](0025-one-transfer-verb.md) | One verb for a transfer | accepted | `TransferBuilder` keeps one verb, `transfer(debit, credit, amount)`, and `pay`, `deposit`, `withdraw` and `movement` all go. `Ledger::transfer(debit, credit, amount, reference)` commits the single-movement case with no builder, and its reference is mandatory because a minted deposit consumes nothing and would otherwise replay. A movement amount is always positive. Supersedes the builder clause of 0018; depends on 0026. |
| [0026](0026-mint-the-offset-for-an-unfloored-account.md) | An account with no floor mints its offset and selects no posting | accepted | Selection exists to prove that an account holds what it owes. So an account that permits overdraft creates one negative posting for its whole net debit, and consumes nothing. A deposit then reads one account row and no postings. Two deposits claim no common row, which removes the race 0024 describes. The live set of such an account only grows from its own debits now, and the read-triggered fold of 0024 nets it. Enables 0025. |
| [0027](0027-a-balance-ceiling.md) | A balance ceiling: credits must not exceed debits | accepted | `AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT` on bit 4 forbids a positive balance, which is the mirror 0012 recorded as missing. It bounds the balance alone, because a positive posting is what every credit creates. Both flags together are refused at `create_account`. The floor also forbids a negative posting, so the pair would leave an account unable to hold a posting of either sign. Checked in `validate_and_plan` and re-checked inside the commit transaction as `SurplusExceeded`. No migration and no `CANONICAL_VERSION` bump. |
| [0028](0028-one-commit-sequence-over-a-store-transaction.md) | One commit sequence over a store transaction | accepted | `CommitStore::begin` returns a `LedgerTx`, and `apply_envelope` and `apply_transition` hold the commit order once over it, with both high-level methods provided. Each backend carried the whole policy before, and the two copies had drifted. The in-memory store derived the projected balance before the apply, and the SQL store read it after. The atomicity does not move, because the transaction is still the store's and every guard still reads inside it. So a provided method stays overridable for the sharded backend 0015 reserved. A spend reports a key and not a posting, because `FOR UPDATE` cannot join the asset registry on PostgreSQL. Refines 0015. No migration and no `CANONICAL_VERSION` bump. |
| [0029](0029-an-atomic-batch-of-transfers.md) | An atomic batch of transfers, applied in order | accepted | `CommitStore::commit_batch` and `Ledger::commit_all` apply several transfers in one transaction, in the order given, so a leg can spend what an earlier leg delivered. The movements of one transfer stay simultaneous, and the posting model does not change. A later request runs after the earlier one wrote its rows, so a consumed posting still names a committed posting. A `BatchOverlay` in `kuatia-core` carries the consumed ids, the created postings and the balance deltas across the legs. Resolve and validate run before the transaction. The semantics are sequential and the net is never committed, since a net erases the gross flow and passes a floor breach in the middle. The account-head locks are taken once for the union of the involved accounts, sorted, or two batches that share an account deadlock. No migration and no `CANONICAL_VERSION` bump. |
| [0030](0030-the-side-of-a-posting-is-a-type.md) | The side of a posting is a type, not a sign | accepted | `Posting` and `NewPosting` carry a `Side` beside a magnitude that is never negative. `signed()` applies it where a signed value is still what the work needs. A caller names the side, so arithmetic can produce a wrong magnitude and never an inverted entry. The preimage writes the same bytes, so `CANONICAL_VERSION` holds at 6 and no stored hash moves. Conservation does not get stronger. A consumed posting is a deleted credit leg, and change is a credit leg with no counterpart. So the gross pair comes from the per-account delta instead. |
| [0031](0031-an-account-declares-its-normal-side.md) | An account declares the side it normally stands on | accepted | `AccountFlags::CREDIT_NORMAL` on bit 5 states which side an account is normally on, and enforces nothing. A signed balance is a net credit position, which is the arithmetic the ledger needs and not how a report reads. So `balance_in_normal_side` orients it, and a negative figure from that read is a contra balance. Debit normal is the default. No column and no `CANONICAL_VERSION` bump. |
| [0032](0032-the-turnover-of-an-account.md) | The turnover of an account, beside its balance | accepted | A cache point carries a gross debit and a gross credit beside the balance. `Ledger::turnover` reads them the way `balance` reads the snapshot and the tail. Both are magnitudes and neither falls. The pair counts the legs that face a counterparty, and derives the debit side from the balance. So change counts on neither side, a compaction counts as nothing, and a pass-through counts on both. Bounded by one account, so 0023 permits it. |
| [0033](0033-a-clearing-account-nets-to-zero.md) | A clearing account nets to zero | accepted | `AccountFlags::BALANCE_MUST_NET_TO_ZERO` on bit 6 bounds the balance at exactly zero and bounds no posting, so value passes through inside one entry and settles in none. Checked in `validate_and_plan` and re-checked inside the commit transaction as `NotCleared`. Refused beside either balance constraint as redundant, not contradictory. Closes the gap 0027 recorded. |
| [0034](0034-a-report-of-independent-commits.md) | A report of independent commits | accepted | `Ledger::commit_each` commits each transfer on its own and returns one `Result` per input, in input order. A refusal costs that transfer alone, where 0029 discards the batch and `run_transfers` reverses the successes. It is a loop over `commit`, so it adds no commit sequence and inherits every guard. There is no outer `Result`, because no failure is global and an empty slice commits nothing. No cap applies, because the cap of 0029 bounds one transaction's lock hold. No overlay either: each transfer commits before the next resolves, so the store is the overlay. |
| [0035](0035-the-metadata-of-an-account-can-change.md) | The metadata of an account can change | accepted | `Ledger::set_metadata` appends a version carrying a new map, over the `commit_transition` the lifecycle verbs already use. The `accounts` row is keyed by version and the metadata is a column on it, so the storage needed no change and no migration. `transition` now mutates the whole `Account` and not its flags alone. The whole map is replaced, not merged. A frozen account accepts the change, a closed one refuses it, and a holding account refuses it as `InflightMetadataIsFixed`, because 0009 puts the deadline of a hold in that map. |
| [0036](0036-the-error-enums-are-closed.md) | The error enums are closed to exhaustive matching | accepted | `#[non_exhaustive]` on the seven error enums that break no match site: `LedgerError`, `ValidationError`, `StoreError`, `PostingError`, `AmountError`, `InvalidDate` and `ParseDecimalError`. A caller writes its wildcard arm one time instead of once per release. Nothing in the workspace changed, because every `Display` and `source` impl is in-crate and every test and example already ends in a catch-all. `BatchOverlayError`, `ResolveError` and `TransferError` stay open: their `From` impls in `kuatia` have no `LedgerError` to return for an unnamed source. The store outcome enums stay open as a closed protocol, and `Side`, `PostingState`, `PostingFilter` and `InflightState` stay open as closed domains. |
| [0037](0037-a-caller-supplied-commit-time.md) | A caller-supplied commit time, for an import | accepted | `Transfer::created_at` lets an import keep the instant its source ledger recorded, so `balance_as_of` answers for the real dates. 0019 rejected this and named the hazard: a row behind a watermark that `balance` never folds while `balance_exact` counts it. The guard makes that unreachable, refusing an instant at or below the newest cache point of any `(account, asset)` the commit touches. The instant is outside the content address, so an imported entry keeps its `TransferId` and `CANONICAL_VERSION` holds at 6. A native commit reads nothing extra. The event stream still orders by `seq`, so imported history reaches a subscriber as new. Amends 0019. |
| [0038](0038-the-audit-walk.md) | The audit walk, and the one read that crosses every account | accepted | `Ledger::verify` walks the store and reports what it cannot reconcile: conservation per transfer, the recomputed id, live-index agreement, cache-point agreement and the account version chains. Each check asserts a claim a record made and nothing enforced after write time. `kuatia_core::verify` holds the pure half. Migration 018 adds a nullable `canonical_version`, because the version byte is in the preimage and a recompute would otherwise call every pre-0.4.0 row tampered; `NULL` reads as unverifiable. `page_live_postings` is the one trait read no account bounds, exempted from 0023 as an administrative operation off the request path. The walk is point-in-time, because the log pages by a commit time that is not unique. |
| [0039](0039-the-read-consistency-model.md) | The read consistency model, stated | accepted | No read takes a transaction, so a read beside a commit is eventually consistent, and every document implied a guarantee instead of stating one. `balance_exact` is one aggregate and cannot be split. `balance`, `balance_as_of` and `turnover` read a cache point and then fold a tail, so they can answer from an older state. `balances` and `holdings` are a read per subaccount or asset, so one answer can mix instants. Every read answers from committed state, because a commit is one store transaction. `balance` equals `balance_exact` once no commit is in flight, which is what "at rest" meant. Documentation only. Answers recommended future ADR 7. |
| [0040](0040-a-settlement-is-one-transaction.md) | A settlement of an inflight is one transaction | accepted | `confirm`, `confirm_all` and `void` each looped over their legs and committed one at a time, so a failure on leg `k` left the legs before it applied and the caller owned a compensation it had no verb for. The three verbs now build one transfer per leg and pass the set to `commit_all` (ADR-0029), so a refusal on any leg applies none of them. Each leg keeps its own content address and stays reversible alone. `confirm` also checks the running claim on one hold against that hold once, rather than each movement against the same balance. The cost is `MAX_BATCH_TRANSFERS`, which now bounds the leg count of one settlement. |

## Removed records

Eight records were removed when the side of a posting became a type. Each
described a design that no longer exists anywhere in the code, and replaying it
taught a reader nothing. Git holds them. A sentence that superseded or refined
one now names the design in prose instead of linking to it.

| Design | Where it went |
|---|---|
| The signed-posting model | A posting names a [`Side`](0030-the-side-of-a-posting-is-a-type.md) now. |
| The saga commit pipeline | [ADR-0015](0015-atomic-storage-commit.md) made a commit one store transaction. |
| The dumb-storage saga recovery | [ADR-0015](0015-atomic-storage-commit.md). There is no half-applied state to recover. |
| The `AccountPolicy` enum | [ADR-0012](0012-single-debit-must-not-exceed-credit-flag.md) collapsed it into one flag. |
| The reservation protocol | [ADR-0017](0017-one-live-set-no-reservations.md) retired it. A posting is live or spent. |
| The active and reserved index tables | [ADR-0017](0017-one-live-set-no-reservations.md) left one live set. Migrations 004 and 008 still record the rebuild. |
| The write-ahead account transition | [ADR-0015](0015-atomic-storage-commit.md) made a transition one atomic write. |
| The merged live-posting table | The merge is the schema now, and [ADR-0017](0017-one-live-set-no-reservations.md) owns what it means. |

The numbers were not left as gaps. The surviving records were renumbered from
0001 in their original order, so every reference in the code and the documents
moved with them.
## Recommended future ADRs

These are real decisions. Their rationale lives in the code and the documents,
and no record captures it yet. They are in rough order of priority:

1. **A content-addressed transfer id, and the rejection of a sequential hash
   chain**: `TransferId = double-SHA-256(canonical bytes)` gives idempotency and
   tamper evidence. The record must also say why the design turned down a hash
   chain per transfer, which was a concurrency bottleneck. See the "No
   Sequential Hash Chain" section of `architecture.md`.
2. **The split between the pure core and the async layer**: `kuatia-core` is
   deterministic and does no IO. It holds the validation, the selection and the
   hash, and a golden vector can test it. The async layer holds the storage and
   the commit engine.
3. **An id that Rust generates through `AutoId`, with no `AUTOINCREMENT` and no
   `SERIAL`**: the application owns the identity, as a snowflake-style `i64`.
   That allows a later sharding with no coordination by the database.
4. **An append-only, versioned account, plus snapshot pinning**: nothing
   modifies an account in place. A snapshot hash guards against a TOCTOU race
   between the load and the apply.
5. **A move of the posting selection into SQL**: an amount column orders
   numerically now (ADR-0016), so a greedy largest-first selection can run as a
   query. Today the ledger fetches every live posting instead. Nobody has
   decided whether the resolve decision belongs in the store at all.
6. **Retention for the spent postings and the append-only logs**: three things
   grow without bound. Those are the immutable `postings` table, the transfer
   log, and the derived event stream (ADR-0005). An archive and a retention
   policy are both deferred, and that omission is deliberate today. The live
   index keeps the spent history physically apart from the live set
   (ADR-0011), which is where a retention policy applies.
7. ~~**The consistency model for a read and a projection**~~: written as
   [ADR-0039](0039-the-read-consistency-model.md).
8. **An accounting class on an account**: an account has no dimension for an
   asset, a liability, equity, income or an expense. So the ledger cannot group
   a balance sheet or a profit-and-loss statement. Nobody has decided where that
   class belongs: on the account, in metadata, or outside the ledger. See
   [accounts.md](../accounts.md#accounts-carry-no-accounting-class).
9. **Whether tenancy belongs in the ledger**: `Book` gates participation and
   isolates nothing, so a tenant is a separate `Store` today. Nobody has
   decided whether the ledger must own a tenant dimension instead. See
   [glossary.md](../glossary.md#books-are-not-a-tenancy-boundary).
10. **A balancing movement, which moves as much as the account holds**: this is
   TigerBeetle's `balancing_debit` and `balancing_credit`, and it is the sweep
   case and the payout case. It is deferred and the reason is a race, not a
   cost. `resolve` runs read-only before the commit transaction, so an amount
   it chose from a balance can be stale by the time the transaction opens.
   TigerBeetle decides the amount inside its state machine. Matching that means
   moving the resolve step inside the store transaction, which is the split
   recommended record 2 above exists to defend.
11. **A pending amount on an account**: TigerBeetle carries a pending debit and
   a pending credit counter per account, so one read reports what is held. A
   hold here is a per-destination subaccount (ADR-0009), so the same question
   costs a read per subaccount and no counter exists to drift. Nobody has
   decided whether the convenience is worth a stored figure that every commit
   must keep true.
12. **A write route on the dashboard**: `kuatia-dashboard` serves six `GET`
   routes and the library is the only write path. A write route would put the
   guarantees of the ledger behind HTTP, and it would make Kuatia a service
   rather than a library. That is a product decision and not a technical one.
13. **A re-check of the asset of each consumed posting**: `resolve_envelope`
   trusts the `(account, asset)` key the loader gives it, rather than reading
   the asset of each consumed posting back. ADR-0014 left the gap, and the
   audit walk reports the result afterwards instead of refusing it at the
   commit. The selection pass is the one place that still works in bare values,
   so the fix wants the resolve benchmark of ADR-0041 first.
