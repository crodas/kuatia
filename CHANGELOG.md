# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Upgrading from 0.4.0

In this order, before the first commit against an upgraded database:

1. **Apply migrations 016, 017 and 018.** 017 is per-dialect, because the
   turnover columns hold money and the column types differ. 018 is shared and
   adds a nullable `canonical_version` to `transfers`. The runner records each
   one, so a second run is a no-op.
2. **Expect every row written before 018 to read as unverifiable.**
   `Ledger::verify` recomputes a transfer id from the canonical bytes, and the
   version byte is part of that preimage. A row that records no version cannot
   say which preimage wrote it, so the walk reports it as unverifiable and never
   as tampered. Rows written from now on carry their version and verify.
3. **Move off the four builder verbs.** `pay`, `deposit`, `withdraw` and
   `movement` are gone. A caller writes `transfer(debit, credit, amount)`, and
   the amount must be positive, because the side the posting lands on carries
   the direction (ADR-0017).
4. **Take a `Result` from `TransferBuilder::build`.** The verb converts an
   account as well as an amount, so either argument can fail.
5. **Rename `kuatia_core::floor_balance_keys` to `constrained_balance_keys`.**
6. **Set `DEBIT_MUST_NOT_EXCEED_CREDIT` on any account whose
   `InsufficientFunds` you relied on.** Only an account with that flag returns
   it now. An account with no balance flag mints the offset it owes instead, and
   it reads no postings (ADR-0018, ADR-0026).
7. **Add a wildcard arm to every `match` on a library error.** `LedgerError`,
   `ValidationError`, `StoreError`, `PostingError`, `AmountError`, `InvalidDate`
   and `ParseDecimalError` are `#[non_exhaustive]` now, so a later refusal is no
   longer a breaking change (ADR-0036).
8. **Fill the new fields of any struct literal you build.** `TransferRecord`
   gained `canonical_version` and `Transfer` gained `created_at`. The builder
   and `Default` are unaffected.
9. **Implement `begin`, the steps of `LedgerTx`, and `page_live_postings` in a
   hand-written `Store`.** `commit_envelope` and `commit_transition` are
   provided methods now, and so is `commit_batch` (ADR-0028). The whole batch
   therefore needs no backend code.
10. **Split a settlement of more than `MAX_BATCH_TRANSFERS` legs.** `confirm`,
    `confirm_all` and `void` settle in one transaction now, so a longer
    settlement is refused with `BatchTooLarge`. A refusal inside one arrives as
    `BatchRejected`, which names the position of the leg and carries the error
    it would have produced alone (ADR-0040).

`CANONICAL_VERSION` stays 6, so a stored transfer id still reproduces. The
0.4.0 section had to say the opposite.

### Added

- `kuatia_core::allocate(total, weights)`, which splits one amount into exact
  parts. Dividing a payment between parties was the caller's arithmetic, so
  every caller picked its own remainder rule and two callers in one application
  picked two. An inexact split is not a rounding choice: conservation refuses it
  and the refusal names the asset, not the mistake. The rule is largest
  remainder, ties broken by position, so the parts sum to the total exactly,
  each part is within one minor unit of its exact share, and the same input
  always gives the same split. There is no split verb: the caller feeds each
  part to `TransferBuilder::transfer`, which stays the only one (ADR-0043).
- An example, `split`, which divides one dollar between three parties.
- A deterministic fault injection in `crates/kuatia/tests/simulation.rs`. A
  store wrapper fails the nth step of a commit transaction, and `Ledger::verify`
  is the assertion, so the invariant is the library's own and not the test's.
  ADR-0015 claims a commit is all-or-nothing and removed the whole recovery
  subsystem on that claim, and no test asserted it. The sweep covers every step
  of one commit and three points inside a batch, and the step number is the
  whole reproduction (ADR-0042).
- Property tests in `kuatia-core` and `kuatia-money`, over the greedy selection,
  the agreement between resolve and validate, the content address, the 16-byte
  storage codec, the checked arithmetic and the decimal round trip. The codec is
  the one piece whose failure is silent: ADR-0016 lets the database order an
  amount column directly, and one inversion would corrupt `MIN`, `MAX` and every
  range predicate with no error (ADR-0042).
- `Finding::MissingLivePosting`, a sixth kind of finding for the audit walk. A
  posting a transfer created that is neither live nor consumed is value that
  left the ledger with no entry for it.
- Benchmarks in `crates/kuatia/benches`, one per cost claim a record makes, with
  the figures in a new `doc/performance.md`. Six records claimed a cost and none
  carried a figure, so each was argued from the shape of the code. The targets
  are `commit`, `reads`, `audit` and `durability`, the last behind the `sqlite`
  feature. No record quotes a number, because a record outlives the machine that
  produced it (ADR-0041).

### Fixed

- `Ledger::verify` checks the live index in both directions. It required every
  live row to be a real posting that nothing consumed, and nothing required the
  converse: that a posting a transfer created is still live unless a transfer
  consumed it. So a row deleted from the live index out of band was invisible,
  which is the exact shape a half-applied transaction would leave, and the one
  fault class the walk existed to catch was the one it missed. The fix costs no
  new store read, because a created posting's id is the transfer plus its
  position in the envelope. Found by the fault injection on its first run
  (ADR-0042).
- `InMemoryStore` indexes its event log by dedup key. An append deduplicates on
  that key and used to find it by walking the whole stream, formatting a key per
  stored event, so every commit paid for every event the ledger ever recorded.
  A batch of thirty-two transfers fell from 646 µs to 299 µs, and a commit
  against a live set of 1024 postings fell from 996 µs to 145 µs.
- `InMemoryStore` indexes its live postings by `(owner, asset)` and by base
  account. It held them in one map and filtered that map on every per-account
  read, so a balance read of one account paid for every live posting in the
  store, and so did the balance guard inside a commit. A read beside 1024 other
  funded accounts fell from about 47 µs to 264 ns. A read on an account that
  owns most of the live set costs about half as much again, which is the trade
  an index makes.

  Both were in the reference store and in neither backend's design: the SQL
  backend always had both indexes. The benchmarks of ADR-0041 found them on
  their first run.

### Added

- `Ledger::verify`, the audit walk. Nothing checked that the store still holds
  what the ledger claimed: every invariant was enforced when a row was written
  and none was re-checked, so a row edited in the database, a hot index that
  drifted, or a cache point that no longer matched its watermark each passed
  unnoticed. The walk runs five checks, each asserting a claim a record made:
  conservation per transfer, the recomputed transfer id, live-index agreement,
  cache-point agreement, and the account version chains. It returns a
  `VerifyReport` of what it read and a `Vec<Finding>` of what it could not
  reconcile, and it repairs nothing. `kuatia_core::verify` holds the pure half
  as `check_conservation` and `check_id` over a `RecordFault`. The walk crosses
  every account, which ADR-0023 forbids of a request-path read, so ADR-0038
  states the exemption for an administrative operation. It is point-in-time:
  the transfer log pages by a commit time that is not unique, so a commit
  landing during the walk can be read twice or missed (ADR-0038).
- `PostingStore::page_live_postings`, which pages the whole live index by
  posting id with no account filter. It exists for the audit walk, and it is
  the only read on the trait that no account bounds.
- Migration 018 adds a nullable `canonical_version` to `transfers`. The version
  byte is part of the hash preimage, so recomputing a row written under an
  older version would report it as tampered. A row written from now on records
  its version, and a row already present stays `NULL` and reads as
  unverifiable.
- An example, `verify`, which runs the walk against an in-memory ledger.
- `Transfer::created_at` and `TransferBuilder::created_at`, which record the
  instant a source ledger committed an entry, so an existing history can be
  imported and `balance_as_of` answers for the real dates. `None` takes the
  clock, which is every native commit. The instant is outside the content
  address, so an entry imported with its original movements, reference and
  value date keeps the `TransferId` it had, and `CANONICAL_VERSION` holds at 6.
  ADR-0019 rejected this feature and named the hazard: a row behind a cache
  watermark that `balance` never folds while `balance_exact` counts it. The
  ledger now refuses a supplied instant at or below the newest cache point of
  any `(account, asset)` the commit touches, as
  `LedgerError::CommitTimeBehindWatermark`, which makes that case unreachable.
  An import therefore runs into a fresh ledger or before the reads that build
  those points. The event stream still orders by `seq`, so imported history
  reaches a subscriber as new (ADR-0037).
- `Ledger::set_metadata`, which replaces the metadata of an account as a new
  version. The metadata was create-only, so a correction needed a second
  account and split one entity's history across two ids. The `accounts` row is
  already keyed by version and the metadata is a column on it, so nothing
  stored changes and no migration runs. The whole map is replaced and not
  merged. A frozen account accepts the change, because a freeze bars a
  transfer and not a record-keeping change. A closed account refuses it. A
  holding account of an inflight transaction refuses it as
  `LedgerError::InflightMetadataIsFixed`, because its map carries the deadline
  that `expire_due` reads back (ADR-0035).
- `LedgerEventKind::AccountMetadataChanged`, emitted by `set_metadata` and
  keyed on `(account, version)` like the other account transitions.
- `Ledger::commit_each`, which commits each transfer on its own and returns one
  `Result` per input, in input order and of the same length. A refusal costs
  that transfer alone, where `commit_all` discards the batch and
  `workflow::run_transfers` reverses the successes. It is a loop over `commit`,
  so it adds no commit sequence and inherits every guard. There is no outer
  `Result`, because no failure of the call is global and an empty slice commits
  nothing. No cap applies either: the cap on a batch bounds how long one
  transaction holds the account-head locks, and this verb holds one
  transaction at a time (ADR-0034).
- `Side`, which is `Debit` or `Credit`. A `Posting` and a `NewPosting` now
  carry one beside an `Amount` that is a magnitude. A caller names the side,
  and the stored sign comes from it. Arithmetic can produce a wrong magnitude
  and never an inverted entry. `Posting::new` refuses a negative magnitude.
  `signed()` applies the side where a signed value is still what the work
  needs, and `Side::split` reverses it on a storage read. Nothing stored moves:
  the preimage writes the same bytes, so `CANONICAL_VERSION` holds at 6 and no
  `TransferId` changes (ADR-0030).
- `AccountFlags::CREDIT_NORMAL`, which declares that an account is normally net
  credited and enforces nothing. `Ledger::balance_in_normal_side` orients a
  balance onto that side. So a boundary account states a positive figure where
  `balance` reads negative, and a figure that comes back negative is a contra
  balance. Debit normal is the default (ADR-0031).
- `Ledger::turnover`, the gross debit and credit of one account over its whole
  history. A balance says where an account stands and only this says how much
  passed through it. Both totals are magnitudes and neither falls. It counts
  the legs that face a counterparty. So change counts on neither side, a
  compaction counts as nothing, and value routed through a clearing account
  counts on both. A cache point stores the pair beside the balance, and
  migration 017 adds the two columns (ADR-0032).
- `AccountFlags::BALANCE_MUST_NET_TO_ZERO`, which bounds a balance at exactly
  zero. Value passes through a clearing or suspense account inside one
  transfer, and settles in none of it. An entry that would leave value behind
  is refused as `NotCleared`, in validation and again inside the commit
  transaction. It bounds the balance and never a posting, which is what lets
  one transfer credit the account and debit it at once. `create_account`
  refuses it beside either balance bound, as
  `LedgerError::RedundantBalanceConstraint` (ADR-0033).
- `kuatia_core::totals`, which holds what an envelope moves: the signed change
  per account, and the gross debit and credit per asset. The two sides of an
  envelope are not the two sides of the book, so a deposit satisfies
  conservation as zero against zero. This is what reports it as 500 against
  500. `ConservationViolation` carries the pair.
- Two examples, `turnover` and `clearing_account`, both on the in-memory store.

### Changed

- `Ledger::confirm`, `Ledger::confirm_all` and `Ledger::void` settle every leg
  in one transaction. Each looped over its legs and committed one at a time, so
  a failure on one leg left the legs before it applied, and the caller owned a
  compensation it had no verb for. The three verbs now build one transfer per
  leg and pass the set to `commit_all`, so a refusal on any leg applies none of
  them. Each leg keeps its own content address and stays reversible on its own.
  `MAX_BATCH_TRANSFERS` now bounds how many legs one settlement takes, and a
  longer settlement is refused with `LedgerError::BatchTooLarge`. A refusal
  inside the transaction arrives as `LedgerError::BatchRejected`, which names
  the position of the leg and carries the error it would have produced alone.
  `confirm` also compares the running claim on one hold against what that hold
  holds, rather than each movement against the same balance (ADR-0040).
- `TransferRecord` gained a `canonical_version` field, so a struct literal
  needs it. This breaks a third-party `Store` implementation that constructs
  the record.
- `Transfer` gained a `created_at` field, so a struct literal needs it. The
  builder and `Default` are unaffected, and the field deserializes to `None`
  when absent.
- `#[non_exhaustive]` on seven error enums: `LedgerError`, `ValidationError`,
  `StoreError`, `PostingError`, `AmountError`, `InvalidDate` and
  `ParseDecimalError`. A `match` on any of them now needs a wildcard arm, and a
  rejection added in a later release reaches that arm instead of breaking the
  build. A caller rewrites its arms one time rather than once per release, which
  is what the four variants added in this cycle cost it. `BatchOverlayError`,
  `ResolveError` and `TransferError` stay open, because a caller matches the
  `LedgerError` they convert into. The store outcome enums stay open as a
  closed protocol, and `Side`, `PostingState`, `PostingFilter` and
  `InflightState` stay open as closed domains (ADR-0036).
- `LedgerEventKind` and `LedgerError` each gained a variant, so an exhaustive
  match over either one needs a new arm. The event kind is
  `AccountMetadataChanged` and the error is `InflightMetadataIsFixed`.
- `ValidationError::NegativePostingOnNonSystemAccount` is
  `DebitLegForbidden`, and it carries a magnitude rather than a negative value.
  `NegativeMagnitude` and `NotCleared` are new. `LedgerError` gains `Posting`
  and `RedundantBalanceConstraint`.
- `BalanceProjection` holds a `BalanceCachePoint`, which groups the balance, the
  two turnover totals and the watermark. `append_balance_projection` takes that
  struct, because three bare `Amount` parameters of one type let a caller swap
  two without a word from the compiler.
- The ADR set is renumbered from 0001. Eight records that described designs no
  longer in the code were removed, and a `Removed records` table in
  `doc/adr/README.md` says where each design went.

- The store answers a set in one statement wherever the caller knows the set up
  front. A commit used to run one statement per created posting in each posting
  table. It took one lock per account it involved, and one balance read per
  bounded key. It also wrote a row per involved account in the participation
  index, all while it held the account locks. The consumed postings cost a
  locking read and then a delete, and the delete is already the claim. So
  `RETURNING` reports the same rows from the same statement. Outside the
  transaction, `get_accounts` called `get_account` per id and
  `get_posting_states` read the two posting tables separately. `LedgerTx` grew
  `lock_accounts` and `live_balances`, and `PostingStore` grew `live_balances`,
  each provided over its single-key form so a backend that cannot do better
  keeps working. A key with no live posting reads as zero and never as missing,
  because a caller asks for it to check a bound against it. A grouped balance
  is one account and one asset per group, so no read folds value across
  accounts (ADR-0023). The sums stay the exact ones (ADR-0016).
- A create no longer probes for the row it is about to insert. `SELECT ... FOR
  UPDATE` locks nothing on PostgreSQL when the row is absent, and that is the
  only state a create races on. So the lock was nothing, and the `ON CONFLICT
  DO NOTHING` affected count was already the decision. `create_asset` and
  `create_book` are one statement and no transaction now. `create_account`
  keeps its transaction, because the version row and the head row must land
  together. Every lock over a row that exists is unchanged.
- `CommitStore` now has one required method, `begin`, which returns a
  `LedgerTx`: the open transaction as the steps a commit needs. The commit
  sequence lives in `kuatia_storage::tx::apply_envelope` and
  `apply_transition`, and `commit_envelope` and `commit_transition` are
  provided over them. Each backend carried the whole policy before, and the two
  copies had already drifted. The in-memory store derived the projected balance
  before it applied the spends and the creates, and the SQL store read it
  after. Both answers agreed, and a guard written two times is a guard that can
  disagree with itself. The atomicity does not move: the transaction is still
  the store's, a commit is still one `BEGIN..COMMIT`, and every guard still
  reads inside it. A backend that can apply a whole transfer more cheaply can
  still override either provided method. *(breaking for a hand-written `Store`
  outside the workspace, which now implements `begin` and the `LedgerTx` steps
  instead of the two commit methods)* (ADR-0028)

### Added

- `Ledger::commit_all(&transfers)` commits several transfers as one atomic
  unit, applied in the order given, through the new
  `CommitStore::commit_batch`. A leg can spend what an earlier leg delivered.
  So an account that forbids overdraft can be funded and spent from with no
  commit in between. The movements of one transfer stay simultaneous, and the
  posting model does not change. A later request runs after the earlier one
  wrote its rows, so a consumed posting still names a committed posting. Each
  leg keeps its own content address, value date, book and reference, and
  reverses on its own. `workflow::run_transfers` stays for a sequence longer
  than `MAX_BATCH_TRANSFERS`, and for the case where the progress of the
  earlier legs must survive a later failure. `commit_batch` is provided over
  `CommitStore::begin`, like the single commit, so no backend writes batch code
  and none can make one non-atomic (ADR-0028, ADR-0029)
- `BatchOverlay` in `kuatia-core`, the state a batch folds forward between its
  legs. Resolve and validate run before the commit transaction, so neither sees
  what the batch itself planned. It carries the consumed posting ids, the
  created postings and the balance deltas.
- `Ledger::transfer(debit, credit, amount, reference)` commits a
  single-movement transfer with no builder. The reference is an argument and
  not an option. A transfer id is the hash of its content, and a debit account
  that permits overdraft consumes nothing. So two calls of the same amount
  between the same pair of accounts would be one transfer, and the second
  commit would report a replay. Reach for `TransferBuilder` and
  `Ledger::commit` for a book, a value date, or a compound entry.
- `AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT`, a balance ceiling at zero, with
  `Account::credit_must_not_exceed_debit(id)` and `Account::forbids_surplus()`.
  ADR-0012 recorded the missing mirror of the floor, and this closes it. Set it
  on the account at the boundary of the ledger to say that the ledger must
  never owe value to the outside world. It bounds the balance alone and never a
  posting, because a positive posting is what every credit creates. That
  asymmetry is why `Ledger::create_account` refuses both flags at once, as
  `LedgerError::ConflictingBalanceConstraints`. The pair would leave an account
  unable to hold a posting of either sign. The store re-checks it inside the
  commit transaction, as `CommitRejection::SurplusExceeded`, so it is strict
  and not best-effort. There is no migration: `accounts.flags` already held the
  bit and `CANONICAL_VERSION` does not move.

- `Ledger::compact(account, asset)` folds the live postings of one `(account,
  asset)` into a single posting of their net sum, through the same commit path
  a transfer takes. An account that permits overdraft gathered postings nothing
  would ever consume. Selection takes positive postings alone, and a deposit
  nets to zero on the boundary account, so selection never visited it. That
  account gained a posting per deposit and per withdrawal, and every read that
  summed or listed the set paid for it. A compaction is balance neutral, so no
  balance read changes its answer. A balance read also compacts in the
  background once the live set passes `compaction_threshold`, on the trigger
  that already appends a cache point. `ProjectionConfig` carries that threshold
  and `compaction_limit`, which caps one call so a long-neglected account
  converges over several. See ADR-0024.
- `PostingStore::live_posting_count(account, asset)` counts the live rows of one
  pair. It counts rows and not money, so it is a plain `COUNT(*)`.
- `kuatia` is now the only crate an application names in `Cargo.toml`. It
  re-exports `kuatia-core`, `kuatia-types` and `kuatia-storage`, and the SQL
  backend as `kuatia::sql` behind a new `sqlite` or `postgres` feature. The
  other crates stay published for custom development, such as a hand-written
  `Store`.
- `SqlStore::connect(db_url)` and `Ledger::connect(db_url)` open a database and
  apply the schema, so opening a ledger no longer means naming `sqlx` and
  building the pool by hand. Both own the two traps that cost callers before.
  The SQLite driver must be installed before any connection opens. And
  `sqlite::memory:` gives each connection its own database, so a wider pool
  splits the ledger.
- `kuatia::prelude` exports `SqlStore` under the `sql` feature.
- A `quickstart` example, which the top-level README's quick example is held to
  by a test.
- `Ledger::get_postings(ids)` reads postings by id from the immutable record. A
  committed envelope stores consumed ids alone, so without it a reader could
  not recover the owner or the value of anything a transfer spent.
- `Envelope::reference()` reads the caller's reference out of the reserved
  metadata key. The key was public and the writer was public, and nothing could
  read one back unless it knew to look the key up by hand. It returns bytes,
  because a caller writing the metadata map directly is not held to the UTF-8
  that `TransferBuilder::reference` writes.

### Changed

- `TransferBuilder` has one verb, `transfer(debit, credit, amount)`. `pay`,
  `deposit`, `withdraw` and `movement` are gone. All four pushed the same
  `Movement`, and three of them put the debit and the credit side in a
  different argument position. So a reader had to read the name before the
  arguments meant anything. A payment, a deposit and a withdrawal are the same
  call now. The balance constraint of the account on the debit side is what
  tells them apart. A movement amount must be positive, because a posting takes
  its sign from the side it lands on. `build` returns
  `TransferError::NonPositiveAmount`, so the commit does not fail as a
  conservation violation.
- An account that permits overdraft no longer selects postings. Selection
  exists to prove that an account holds what it owes, and an account with no
  floor has nothing to prove. So resolve creates one negative posting for its
  whole net debit, and consumes nothing. Three things follow. A deposit reads
  one account row and no postings. It used to need the `deposit` verb's
  zero-net-debit trick, which kept the largest live set in the ledger unread.
  Two deposits claim no common row, so they cannot race on the double-spend
  guard. And a funded account that permits overdraft keeps its positive
  postings and takes a negative one beside them. Its balance is unchanged, and
  its live set only grows. `Ledger::compact` and the read-triggered fold net
  it. An application that read `InsufficientFunds` as a credit limit must set
  `DEBIT_MUST_NOT_EXCEED_CREDIT` instead, because only an account with that
  flag can return it now.
- `kuatia_core::floor_balance_keys` is `constrained_balance_keys`. It names the
  accounts with either balance flag, so the loader, its under-fetch guard and
  the check cannot drift.

- A public function that names an account no longer takes an `AccountId`. It
  takes whatever names one. That is the id, a reference to it, an `Account`
  row, or a base `id` as a plain `i64`. An `(id, sub)` pair and the account
  code as a string also work. `AccountId` stays exported, and `AccountId::new`
  and `AccountId::with_sub` stay, because a `const` needs them. A `Ledger`
  method and a `TransferBuilder` verb accept a code, because each one already
  reports a failure. `Account::new`, `Posting::new` and
  `BookBuilder::allow_account` stay infallible, and they take the forms that
  need no parse. The `Store` traits keep a concrete `&AccountId`, because
  `Ledger` holds `Arc<dyn Store>`.
- `TransferBuilder::build` returns `Result<Transfer, TransferError>`. A verb
  now converts an account as well as an amount, and either argument can fail.
  So the deferred error carries both, as `TransferError::Amount` and
  `TransferError::AccountCode`.
- `LedgerError` has an `AccountCode` variant, for an account code that does not
  parse.
- A deposit no longer sums the boundary account's live set. The loader read an
  aggregate for every owner of a created posting. Validation then skipped the
  floor check for an account that permits overdraft. So the largest live set in
  the ledger was summed and dropped unread, on the hottest write path.
- `Ledger::holdings` reads through the cached balance, like every other balance
  read. It asked for the authoritative sum once per registered asset, so one
  call could cost as many live-set aggregates as a ledger has assets.
- A first balance read of an `(account, asset)` now appends its cache point
  whatever `snapshot_interval` says. With no row the storage debounce has
  nothing to key on, so every read folded the account's whole history again.
  That covered every asset, and not only the one a caller asked for. An account
  that never crossed the interval did that for as long as it was read. The
  interval still governs every append after the first.
- The tail read of the balance cache seeks an index instead of scanning an
  account's history. Migration `016` copies a transfer's commit time onto each
  of its participation rows, and indexes the account with that time. The
  account lived on one table and the time on the other, so no index could serve
  both. The row total of an unpaged read that came back short also comes from
  the rows. A second scan of the same window is gone.

### Fixed

- An envelope with more created postings than a `u16` index can name is refused
  as `ValidationError::TooManyCreatedPostings`. A `PostingId` carries that
  index, so a larger envelope minted colliding ids and overwrote its own
  postings without a word.
- The quick example in the README named an asset by a hand-minted `AssetId`,
  which the asset registry made unusable. An amount needs the handle the
  registry returns. `crates/kuatia/README.md` and `doc/crates.md` still showed
  the pre-registry builder verbs taking a separate asset and amount.
- The dashboard's transfer feed showed only the postings a transfer created. So
  a reader could not tell debits from credits, and the value that left an
  account was nowhere on screen. It now renders each transfer as a journal
  entry, with both sides and a pair of per-asset totals. It normalises by sign,
  so a negative created posting reads as the debit it is. A deposit, which
  consumes nothing, had no debit side at all before. The feed also told a
  change output apart from an offset position by nothing, and dimmed both. The
  offset is where a deposit's value comes from. Every account named in the
  dashboard is now a link to its own page; none of them were. The dashboard's
  transfer JSON changed shape with the view: `legs` and `consumes` give way to
  per-asset `debits`, `credits` and totals.
- The dashboard headed every journal entry with its content-address hash and
  nothing else, so a reader could not tell what an entry was for. A transfer
  carries the caller's own label under the reserved reference key. Three fields
  went unread: the reference, the rest of the metadata map, and the value date
  and book. An entry now leads with its reference and keeps the hash underneath
  as its audit key. A metadata value is caller-controlled bytes with no length
  limit, and it need not be text at all. The reserved `inflight` key holds
  CBOR. So a value is shown as text only when it decodes as UTF-8 with no
  control character. Otherwise it is shown as its byte count, with a hex sample
  behind the hover. The demo seeder now gives every transfer a reference. That
  is also what lets two deposits of the same amount to the same account be two
  transfers, and not a replay.
- The dashboard's feed drew every posting, and most of them are the UTXO
  mechanism and not anything that happened. A whole posting is consumed so that
  part of it can move, and the rest comes back as change. An account also takes
  on a negative position to fund the difference. The change and offset lines
  carried the largest figures in the entry, so they dominated the reading. An
  entry now defaults to its movements, at one row per movement, which debits
  the payer and credits the owner. That balances by construction, and it totals
  what the entry moved. `?details=all` restores the posting view with its
  conservation totals. The lines could not simply be dropped. A deposit
  consumes nothing, so its only debit line is an offset, and a hidden offset
  would leave an empty column under a non-zero total. An entry that records no
  payer anywhere has no movement to draw, so it falls back to its postings with
  a note. A reversal is the case that arises.

## [0.4.0] - 2026-12-02

### Upgrading to 0.4.0

In this order, before the first commit against an upgraded database:

1. **Register every asset already in use**, with the precision it was always
   recorded at. A posting now rebuilds its amount from a join on the registry.
   So a posting in an unregistered asset fails its read loudly, and never comes
   back at the wrong scale.
2. **Settle any two assets sharing a code** before migration `015` adds its
   unique index, or the migration fails on them. Two assets under one code
   split every balance held in it, which is the condition the index exists to
   prevent. Only a human knows which row is the real one.
3. **Drain inflight authorizations.** An authorization opened before the
   upgrade cannot be confirmed after it. The leg table is CBOR inside a
   transfer's metadata, and its shape moved twice this cycle. Stored transfer
   ids from 0.3.0 do not reproduce. The content-address preimage moved twice:
   `payer` left it and `value_date` joined it, and `CANONICAL_VERSION` is now
   6. The recorded ids are untouched and still verify against the bytes that
   produced them, so the audit trail is intact. A recompute from its transfer
   under this version gives a different id.

### Added

- `Ledger::authorize_until(transfer, expires_at)`, an authorization with a
  deadline, plus `expire(inflight, now)` and `expire_due(now)` to return its
  funds once that deadline has passed. An authorize with nobody to settle it
  used to park its funders' money indefinitely. The deadline is written onto
  the holding account at creation, where it cannot drift. An expiry runs the
  existing void path, so an expired authorization returns exactly what a void
  returns. That is each posting to the account that funded it, only the
  remainder when some legs were confirmed, and no change to a confirmation.
  Nothing expires on its own: `expire_due` takes the clock and is a method a
  caller schedules. `authorize` is unchanged and records no deadline. See
  [doc/inflight.md](doc/inflight.md#expiry).
- `Ledger::holdings(account)`, every asset one account holds, with what it
  holds of each. A balance read answered for one account and one asset. So a
  caller that wanted to know what an account held at all kept its own list of
  the assets to ask about. Assets the account has no live posting of are absent
  rather than reported as zero. No read aggregates across accounts. So a trial
  balance, a balance sheet and a P&L are the application's to build. The event
  stream is where a cache can hold them (ADR-0023). `holdings` and `balances`
  are bounded by one account, which is what lets the store be sharded on it
  later.
- Amounts are what the ledger stores and what it hands back. `Movement`,
  `Posting`, `NewPosting` and `BalanceProjection` each hold one `Amount`, and
  not an `AssetId` beside a value. An amount serializes with its asset's
  definition, so a stored record decodes with no registry to consult. The
  content address is unchanged: it still hashes the asset's id and the value,
  and a golden vector in `kuatia-core` asserts it. The amount columns are
  unchanged too, so ADR-0016's exact sums and indexes still work. A posting
  read left-joins the registry to rebuild the amount. It fails loudly on a
  missing asset, and it drops no row. `Cent` no longer appears in any public
  signature. An `Amount` gives up `Display`, checked arithmetic that refuses
  two assets, and `minor_units() -> i128`. The other crates reach the integer
  through `kuatia_types::internals`. `AssetId` stays public as the name of an
  asset. *(breaking throughout)* (ADR-0021)
- An asset registry, and an `Amount` that carries its asset. `Asset { id, code,
  symbol, decimals }` is a row written once and never updated; `AssetStore`
  adds `create_asset`/`get_asset`/`list_assets` and migration `014_assets`.
  `Amount` pairs a `Cent` with the `Arc<Asset>` it is denominated in, and only
  a conversion builds one. An integer is minor units, and a string is the
  written form, parsed at the asset's own scale. So `(500, usd)` and `("5.00",
  usd)` are the same amount, and `("5.001", usd)` is refused. `balance`,
  `balance_exact`, `balance_as_of` and `SubAccountBalance` now hand back an
  `Amount`. So a caller cannot add two balances in different assets, and
  `InsufficientFunds` names the asset that fell short. A commit refuses an
  unregistered asset, and a balance read of one fails: an unregistered asset
  has no precision to report at. Each conversion also takes a reference to the
  asset (`("100.00", &usd)`). `Denominate` gives the same conversions from the
  asset's side (`usd.amount("100.00")?`), so one handle serves several
  movements and no clone is needed. `Arc<Asset>` stops at the public API, so
  nothing stored moves and `CANONICAL_VERSION` stays at 6. *(breaking: every
  balance read, and any caller matching on `InsufficientFunds`)* (ADR-0020)
- `Cent: TryFrom<i128>`, the range-checked conversion that previously existed
  only inside the canonical and storage byte decoders.
- `Ledger::balance_as_of(account, asset, as_of)`, the balance as it stood at a
  past commit instant. It is the newest cache point at or before `as_of`, plus
  the transfers committed up to it. `as_of` is commit time in unix
  milliseconds, and never a value date. The commit clock watermarks the cache
  points a read folds against. A past balance cannot be taken from the
  postings, which carry no timestamp, so the read folds transfers. With no
  cache point below `as_of`, it folds the whole history up to it. An as-of read
  appends no cache point. No new storage method and no decision of its own: the
  storage lookup already took an `as_of` (ADR-0013).
- `TransferBuilder::value_date(..)` and the `ValueDate` calendar-day type, for
  an entry booked on a different day than it belongs to. That is a correction,
  a late settlement, or a future-dated order. `TransferQuery` gains
  `from_value_date` and `to_value_date`. So a period report groups by the day
  an entry takes effect, and not by the clock it was typed on. The value date
  is part of the content address, so two entries that differ only in that day
  are two transfers. `CANONICAL_VERSION` moves to 6, and a content address
  computed under an earlier version does not reproduce. `created_at` is
  unchanged and still not caller-supplied. Migration `013_value_date`.
  (ADR-0019)
- `TransferBuilder::reference(..)`, which writes a caller-supplied reference
  under the reserved `REFERENCE_KEY` metadata key. A transfer's id is the hash
  of its content. So a transfer that consumes nothing (a deposit, an issuance)
  cannot distinguish itself from an identical earlier one. The second commit is
  reported as a replay. Setting a distinct reference makes two real deposits
  two transfers; repeating one keeps a retry idempotent. See
  [doc/transfers.md](doc/transfers.md#transfer-identity-give-every-distinct-transfer-a-reference).

### Changed

- A transfer commits in one store transaction. `CommitStore::commit_envelope`
  spends the consumed postings, inserts the created ones, records the transfer
  and appends its event together. So a crash leaves nothing half applied, and
  there is nothing to recover. The write-ahead record and its machinery
  (`SagaStore`, `PendingSaga`, `Ledger::recover`, the reserve/finalize phases)
  are gone, and migration `010_drop_sagas` drops the table. The guards that
  used to be checked before the write are re-checked inside that transaction,
  and they are strict now and not best-effort. They are double-spend (the
  delete's affected count is the atomic single-winner claim), freeze and close,
  and the no-overdraft floor. Multi-transfer composition is a plain LIFO runner
  over `commit` and `reverse` instead of a saga interpreter. *(breaking for
  `Store` implementors, and `Ledger::recover` is gone)* (ADR-0015)
- Amount columns are native integers the database can add up exactly:
  `NUMERIC(39,0)` on PostgreSQL and a 16-byte order-preserving `BLOB` on
  SQLite, through migrations `011`. An amount used to be stored in a form only
  Rust could interpret, so every aggregate was folded in the process that
  asked. The commit transaction could not check a balance until the rows left
  the database. The floor check and the live-balance read are now one exact
  aggregate inside the transaction. That is `SUM()` on Postgres and a
  registered `kuatia_i128_sum` on SQLite, and both raise on overflow instead of
  a wrap. Ordering and range predicates work on the column directly. No
  floating point goes near an amount. Everything that is not an exact aggregate
  over one of these columns is still computed in Rust, with checked arithmetic.
  *(on-disk format change)* (ADR-0016)
- `payer` is provenance and no longer part of a transfer's identity, so it left
  the content-address preimage. Two transfers that differ only in who paid are
  now one transfer, and the second commit is reported as a replay. That is the
  point. The payer is a record of where the funds came from, and not a way to
  make an otherwise identical transfer distinct. *(breaking: a transfer id
  computed under 0.3.0 does not reproduce)*
- `Ledger::asset(code, symbol, decimals)` registers an asset on first sight and
  returns its handle, so naming money takes one line and no invented id:
  `ledger.asset("EUR", "\u{20ac}", 2)`. Idempotent, so setup code calls it
  unconditionally; a code already registered at another precision is
  `AssetRedefined` rather than either definition quietly winning. The id is
  minted in Rust as an account's or a book's is, `code` is unique (migration
  `015_asset_code_unique`), and `AssetStore` gains `get_asset_by_code`. The
  by-id lookup is now `asset_by_id`, and `create_asset` stays for a caller that
  wants to choose the id. *(breaking: `Ledger::asset` has a new meaning)*
  (ADR-0022)
- Anything that names an asset takes `impl Into<AssetId>`:
  `BookBuilder::allow_asset` and the `Ledger` reads (`asset`, `balance`,
  `balance_exact`, `balance_as_of`, `balances`). An `Asset`, an `Arc<Asset>`, a
  reference to either, or the id itself all work. So a caller with a handle
  stops writing `.id` to get four bytes back out of it. The `Store` trait keeps
  `&AssetId`, since it is used behind `Arc<dyn Store>` and a generic method
  would cost object safety.
- An amount conversion takes the value first: `(500, usd)`, `("5.00", usd)`,
  `(500, &usd)`. The asset-first spelling is gone, because one order is enough
  and this one reads the way the money does.
- `Denominate` covers `Asset` as well as `Arc<Asset>`, so `asset.amount(500)?`
  works on a row from `list_assets` and not only on a handle from `asset`. It
  is a trait, so it has to be in scope; the prelude brings it.
- `Asset::scale` is no longer public. It returned a `Scale`, which this cycle
  took off the public surface, so a caller could call it and not name what came
  back. An amount formats and parses itself.
- A decimal amount refuses a second sign. `"--5"` used to strip one sign, parse
  the rest with another, and come back as a positive five. One sign is allowed,
  of either kind, and a digit or a point has to follow it.
- `Ledger::asset` reports `AssetNotFound` only for an absent row. A store
  failure used to arrive as the same error, so a dropped connection told a
  caller to register an asset it had registered already.
- `TransferBuilder`'s verbs take one amount in place of an asset beside a
  value: `.pay(from, to, amount)`, `.deposit(to, amount, external)`,
  `.withdraw(from, amount, external)`, `.movement(from, to, amount)`, where
  `amount` is anything convertible into an `Amount`. A failed conversion is
  held until `build`, which now returns `Result<Transfer, AmountError>`. That
  retires `deposit`'s mid-chain `Result`, which was the one verb that broke the
  fluent chain. *(breaking for every builder call site)* (ADR-0020)
- `kuatia_money::Amount` is `Scale` and `ParseAmountError` is
  `ParseDecimalError`. The old name described a decimal-place count that parsed
  and formatted and was never stored, and it is the name the asset-carrying
  value wants. An asset's scale is reachable as `asset.scale()`. *(breaking)*
  (ADR-0020)
- `SubAccountBalance::value` is `amount`, and carries an `Amount`. *(breaking)*
- The dashboard's hardcoded asset table is gone: it registers its assets in the
  ledger and reads precision back from there. Its `/api/overview` issued
  figures serialize under `value` rather than `issued`.
- The ledger no longer has to be held in an `Arc`. `commit`, `commit_envelope`,
  `reverse`, the inflight entry points and `workflow::run_transfers` take
  `&self`, so `Ledger::new(store)` is usable directly. An `Arc<Ledger>` still
  derefs, so a caller that wants to share one still can. *(breaking only for
  code naming the receiver type)* (ADR-0018)
- `EnvelopeId` is `TransferId` and `EnvelopeRecord` is `TransferRecord`, so the
  public surface speaks of transfers throughout. `Envelope`, `EnvelopeBuilder`
  and `commit_envelope` keep their names as the resolved form. Nothing stored
  changes: no migration, no content address and no dedup key moves.
  *(breaking)* (ADR-0018)
- `Ledger::compute_balance` is `balance_exact`, beside `balance`, so a call site
  says whether it took the cached read or the authoritative one. *(breaking)*
  (ADR-0018)
- `Ledger::with_snapshot_interval` and `with_projection_grace_ms` become one
  `with_projection_config(ProjectionConfig { .. })`. *(breaking)* (ADR-0018)
- `kuatia::saga` is now `kuatia::workflow`, and `run_movements` is
  `run_transfers`, which takes the transfers themselves. Its own `Movement`,
  `PayInput` and `DepositInput` described legs it then rebuilt with
  `TransferBuilder`, and that `Movement` shadowed `kuatia_types::Movement`.
  *(breaking)*
- `ValidationError::OverdraftExceeded` no longer carries a `floor` field. The
  balance model is binary: an account either permits unbounded overdraft or
  forbids any negative balance. So the floor was always zero, and it implied a
  configurable bound that does not exist. *(breaking for callers matching on
  the variant)*

### Removed

- `TransferBuilder::movement_ref` and `pay_ref`. Both pushed the same `Movement`
  as `movement` and `pay`: ADR-0007 meant them for subaccount endpoints, but
  every endpoint is a full `AccountId` already. *(breaking)* (ADR-0018)
- `Ledger::append_cache_point` moves to
  `ledger.projection().append_cache_point(..)`, since it maintains the balance
  cache and reads no balance. *(breaking)* (ADR-0018)
- The reservation protocol, which the atomic commit of ADR-0015 had left without
  a producer. `PostingState::Reserved`, `PostingFilter::{Active, Reserved}`,
  `ReservationId` and `TransitionId` are gone, and `live_postings.reservation` is
  dropped by migration `012_drop_reservation`. A posting is live or spent, with
  nothing in between. *(breaking: `PostingState::Active` is now `Live`, which
  also changes its serde representation, and the dashboard reports a posting's
  status as "Live" rather than "Active")* (ADR-0017)
- Six `Store` write methods: `reserve_postings`, `release_postings`,
  `deactivate_postings`, `insert_postings`, `append_account_version` and
  `store_transfer`. Nothing called them. `Ledger::store()` returns the trait,
  so they were a public route to spend a posting or append a version. None of
  the guards the commit transaction enforces applied. `CommitStore` is now the
  only way either is written. *(breaking for out-of-tree backends)* (ADR-0017)


## [0.3.0] - 2026-07-30

### Added

- Subaccounts: `AccountId` gains a subaccount leg (`{ id, sub }`), so several
  independent balances live under one owner, each individually addressable,
  drained, and closed. Aggregate reads take a base id plus an optional
  subaccount filter; exact operations take the full `AccountId`; balances are
  never summed across subaccounts. (ADR-0007)
- Inflight holds: authorize, confirm, and void value through per-destination
  holding subaccounts. An authorization reserves funds and commits none of
  them, and a void returns them. (ADR-0009)
- IBAN-style account identifiers. `AccountId` has a fixed 20-character
  `Display`/`FromStr` form for presentation and routing, which is a base-36
  body plus two mod-97 check digits. Storage keeps the two integer legs.
  (ADR-0010)
- Cached balance projection. An append-only balance snapshot, refreshed lazily
  off the read path once enough activity accrues, shortens the everyday balance
  read. The authoritative live-posting sum stays the source of truth.
  (ADR-0013)
- `SagaStore::get_saga`, a keyed read for a single write-ahead record, so
  recovery no longer scans every pending record.
- Continuous integration now runs the storage conformance suite against
  PostgreSQL, which covers the Postgres-only `FOR UPDATE` and `ON CONFLICT`
  paths. It also runs the test suite with the i128 Cent backing.

### Changed

- Storage write contract: every `Store` write method returns the number of
  affected rows and makes no domain decision. The saga interprets counts and
  owns idempotency and compensation, with a phase-tracked write-ahead record and
  roll-forward crash recovery in place of a monolithic commit transaction.
  (the dumb-storage saga recovery) *(breaking for `Store` implementors)*
- Account balance constraint collapsed to the single
  `DEBIT_MUST_NOT_EXCEED_CREDIT` flag; overdraft is allowed by default. (ADR-0012)
- The SQL schema separates append-only value tables from disposable
  active/reserved index tables. (the active and reserved index tables, ADR-0011)
- Intent resolution is pure and preserves typed errors across the saga.
- Internal structure. The `Ledger` was split into concern-named submodules. The
  commit-safety invariant is documented and its double-spend guard named
  (ADR-0014). The write-ahead recovery record moved into one `pending` module,
  and the balance computation into one module of its own.

### Removed

- The vestigial `UserData` type and the orphaned withdraw saga step. *(breaking)*

### Documentation

- Document that the ledger supports journaling. A committed transfer is a
  journal entry, a transfer with several movements is a compound journal entry,
  and the transfer log is the accounting journal. Adds `doc/journaling.md` and
  ADR-0008, and notes it in the README overview.

## [0.2.0] - 2026-07-01

### Added

- `kuatia-dashboard`: a server-rendered dashboard and REST API for observing a
  Kuatia ledger over HTTP. Browse accounts, postings, transfers, and the event
  log; inspect per-account balances computed in Rust.

### Changed

- The SQL backend stores binary identifiers as hex text, and structured columns
  as JSON text instead of opaque blobs. So SQL tooling can audit a ledger
  directly. The SQLite and PostgreSQL schemas were unified into a single
  `001_init.sql`.

## [0.1.0] - 2026-06-30

Initial release.

### Added

- Append-only, multi-asset, UTXO-style ledger. Value is tracked as signed
  postings with no mutable balance fields. A transfer consumes and creates
  postings in one step, and it enforces per-asset conservation (`sum(consumed)
  == sum(created)`).
- Intent API: movements (`pay`, `deposit`, `withdraw`) resolved into concrete
  postings by the core, committed through a single `reserve → finalize` saga
  with automatic retry and LIFO compensation.
- Content-addressed transfers (double-SHA-256 of canonical bytes) for
  idempotency and tamper evidence.
- Account policies: `NoOverdraft`, `CappedOverdraft`, `UncappedOverdraft`,
  `SystemAccount`, `ExternalAccount`, with append-only versioned accounts and
  snapshot pinning to guard against TOCTOU races.
- Durable crash recovery via a phase-tracked write-ahead saga record and
  `Ledger::recover()` (roll-forward, not rollback).
- Dumb-storage `Store` trait split into focused sub-traits, with an in-memory
  backend and a SQLite/PostgreSQL backend (`kuatia-storage-sql`).
- A conformance test suite (`store_tests!`) applied to every storage backend.
- Snowflake-style `i64` IDs generated in Rust; the database never assigns IDs.
- Compile-time swappable monetary backing (`i64` default, `i128` via the
  `i128` feature).

### Crates

- `kuatia-money`: the monetary `Cent` type, with swappable integer backing.
- `kuatia-types`: the domain types, which are accounts, postings, transfers and
  books.
- `kuatia-core`: pure, sans-IO logic, which is validation, hashing and posting
  selection.
- `kuatia-storage`: the storage abstraction and the conformance suite.
- `kuatia-storage-sql`: the SQLite and PostgreSQL backend.
- `kuatia`: the async `Ledger` resource and the atomic commit path.

[0.4.0]: https://github.com/crodas/kuatia/releases/tag/v0.4.0
[0.3.0]: https://github.com/crodas/kuatia/releases/tag/v0.3.0
[0.2.0]: https://github.com/crodas/kuatia/releases/tag/v0.2.0
[0.1.0]: https://github.com/crodas/kuatia/releases/tag/v0.1.0
