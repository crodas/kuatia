# Extend account identity with a subaccount dimension

* Status: accepted (`TransferBuilder` clause superseded by ADR-0026)
* Authors: Cesar Rodas
* Date: 2026-07-05
* Targeted modules: `kuatia-types`, `kuatia-core`, `kuatia-storage`,
  `kuatia-storage-sql`, `kuatia` (`ledger`), `kuatia-dashboard`
* Associated tickets/PRs: N/A

## Context and Problem Statement

A single `i64` (`AccountId`) identified an account. Some workloads must
partition the holdings of one account into several distinct balances under the
same owner. A sub-ledger, a per-purpose bucket, an earmark and a reservation are
all such balances. Each one must have its own address. Each one must also drain
or close on its own, with no unrelated top-level account.

Classical accounting calls the general shape a control account with a subsidiary
ledger. A payment system or a bank calls it a sub-ledger, or a set of virtual
accounts under a master account.

That structure must be a first-class part of account identity. An account is a
base id plus a **subaccount**, and each partition is a full account record with
its own policy. So a partition gets its own overdraft rule and its own
lifecycle, and no special-case code gives it one. The default subaccount (`0`)
is the main account of that account. Behaviour does not change for a caller that
uses no subaccount.

## Decision Drivers

* **Partition and attribution**: several balances under one owner, each with its
  own address and each visible as a subaccount of the base account.
* **Per-partition policy**: a subaccount must be able to carry its own policy,
  flags, book, and version, independent of the base account.
* **Segregated balances**: a base account's subaccounts must never be silently
  summed into a single figure.
* **Query by account or by subaccount**: reads must span all subaccounts or
  restrict to one.
* **Least churn and preserved invariants**: the change touches every layer that
  keys on an account; conservation, double-spend, and floor checks must be
  unchanged.

## Considered Options

#### Option 1: Fold the subaccount into `AccountId` (a composite `{id, sub}`, chosen)

Make the account identity itself two legs: `AccountId { id: i64, sub: i64 }`,
with `sub = 0` the main account. Aggregate reads take a base `id: i64` plus an
optional subaccount filter.

**Pros:**

* Good, because there is one identity type. A posting owner, a movement
  endpoint, an account record and a balance key are all `AccountId`. So a
  per-subaccount balance falls out of the keys that are already there, with no
  new wrapper type.
* Good, because "query by account or by subaccount" is explicit. A base read
  takes `(id: i64, sub: Option<i64>)`, where `None` spans every subaccount and
  `Some(s)` restricts to one. An entity operation takes the full `&AccountId`.
* Good, because each `(id, sub)` is a full account record with its own policy.

**Cons:**

* Bad, because a caller that wants a base handle reads `account.id`, and no
  distinct base type exists to pass. The split between a base read (`i64`) and
  an exact entity operation (`&AccountId`) has to stay clear.
* Bad, because it is a large, cross-crate change (the identity gains a field,
  `.0` accesses become `.id`) plus a schema migration.

#### Option 2: A separate `AccountRef { account, sub }` owner/identity type

Keep `AccountId` as the i64 base and add a separate `AccountRef` wrapper as the
owner/endpoint/entity identity.

**Pros:**

* Good, because the base `AccountId` stays a bare i64, so aggregate "all
  subaccounts" reads keep a natural base handle.

**Cons:**

* Bad, because it adds a second account-identity type (`AccountId` vs
  `AccountRef`) that every layer has to convert between.
* Bad, because it is the same cross-crate churn as Option 1, and it does not
  collapse to a single identity.

#### Option 3: Subaccounts as balance buckets that inherit the parent policy

Track a subaccount only on postings, with the account entity keyed by base id
and its policy shared by all subaccounts.

**Pros:**

* Good, because the `accounts` table does not change.

**Cons:**

* Bad, because a subaccount cannot carry its own policy. A partition that must
  stay `NoOverdraft` under a `SystemAccount`/overdraft base account then cannot
  do so. Every structural guarantee that depends on the policy of the partition
  is lost.

## Decision Outcome

Chosen option: **Option 1, fold the subaccount into `AccountId`**. A single
two-leg identity keeps balances segregated by itself, and it lets every
subaccount carry its own policy. The ledger also holds one account-identity type
and not two.

### The identity type

`AccountId { id: i64, sub: i64 }` (in `kuatia-types`). `sub = 0` is the main
account; a non-zero `sub` is a subaccount. `sub` is an `i64`, the same type as
the base id, so it stores directly in a `BIGINT` column with no cast.
Constructors and helpers:

* `AccountId::new(id)`: the main account `{ id, sub: 0 }`.
* `AccountId::with_sub(id, sub)`: a specific subaccount.
* `base()`: the main account of an id (`sub` set to `0`).
* `is_main()`: whether `sub == 0`.

`AccountId` derives `Copy`/`Eq`/`Hash`/`Ord`. Its canonical `ToBytes` is the
base id and then the subaccount, both big-endian. So every content hash folds
the subaccount in, and that covers envelope ids, posting ids and account
snapshots.

### IBAN-style account code

`AccountId` has an IBAN-style string form, so an identifier carries a checksum
and a mistyped one is rejected before it reaches the store. The machine format
is two ISO 7064 mod-97 check digits followed by a 26-character base-36 body,
with no country code. `to_grouped()` adds a space every four characters for
display.

The body does not encode the raw legs directly. The `(id, sub)` pair first goes
through a keyed 128-bit Feistel permutation. Each 64-bit half is then base-36
encoded, at 13 characters each. Without the permutation, a small sequential id
renders as a near-zero code that leaks its value and its order. A base account
and its subaccount also share a visible prefix. After the permutation the codes
look random and unrelated.

Under the default seed, `AccountId { id: 5, sub: 7 }` renders
`221RDWNSN4VCQNK2NN42KJFSAOLI` (grouped `221R DWNS N4VC QNK2 NN42 KJFS AOLI`).

`FromStr` ignores spaces and dashes, upper-cases the input and checks the
structure. It then **validates the mod-97 checksum** and returns
`ParseAccountIdError` on a failure. After that it inverts the permutation to
recover the two legs. Each half is read as a `u64` bit pattern and reinterpreted
as `i64`, so any value round-trips.

The permutation key is a process-global seed with a built-in default. A caller
sets it once at startup with `set_id_seed`, and the dashboard exposes it as
`--id-seed` / `KUATIA_ID_SEED`. A new seed changes every code, so the seed must
stay stable across a deployment. This is obfuscation and not security. Anyone
with the seed can decode a code, so it is no substitute for authorization.

This is a presentation and edge form only. Storage and the low-level uses keep
the two `i64` legs. The SQL schema, the `Store` trait signatures and query
types, the in-memory keys, `ToBytes` and serde (`{id, sub}`) are all unchanged.
So there is no migration and no content-hash impact.

The dashboard exposes the string as a `code` field and routes an account page by
the machine form (`/accounts/<code>`). It parses the code at the route boundary
and checks the checksum there. `Debug` keeps the short `id` / `id.sub` form for
logs.

### The entity model

Each `(id, sub)` is its own **full account record** with its own `policy`,
`flags`, `book`, `version`, `user_data`, and `metadata`. The main account is
`(id, 0)`. The ledger creates, versions, freezes and closes a subaccount exactly
like any other account, and a close still needs zero live postings. The policy
of a subaccount is enforced on its own. So a subaccount can be `NoOverdraft`
while its base account is not, or the other way round.

`AccountId` is the owner of a posting (`Posting.owner`, `NewPosting.owner`,
`NewPosting.payer`) and the endpoint of a movement (`Movement.from`/`to`). It is
also the id of an `Account` and the subject of an `AccountSnapshotId`.
`TransferBuilder::pay` and `movement` move between main accounts; `pay_ref` and
`movement_ref` move between specific subaccounts.

### Reads: by account or by subaccount

Entity operations take the full `&AccountId` (exact): `get_account`,
`get_accounts`, `append_account_version`, `get_account_history`. Aggregate reads
take a base `id: i64` plus an optional subaccount:

* `get_postings_by_account(id: i64, sub: Option<i64>, asset, status)` and
  `get_transfers_for_account(id: i64, sub: Option<i64>)` span every subaccount
  when `sub` is `None` and one when `Some(s)`.
* `PostingQuery`/`TransferQuery` carry a base `account: i64` and
  `sub: Option<i64>`.

### Balances are always segregated

Balances are reported per subaccount and never summed across them:

* `Ledger::balance(&AccountId, &AssetId) -> Cent` reads exactly one subaccount.
* `Ledger::balances(&AccountId, &AssetId, sub: Option<i64>) -> Vec<SubAccountBalance>`
  returns one entry per non-closed subaccount (`sub = None` spans all, `Some(s)`
  filters to one). There is deliberately no API that sums across subaccounts.
* `Ledger::list_subaccounts(&AccountId) -> Vec<AccountId>` lists the non-closed
  subaccounts of a base account.

Closed subaccounts are excluded from the aggregate reads. This inverts the
classical control-account expectation on purpose, where the balance of a parent
is the sum of its subsidiaries. A base account does **not** roll up its
subaccounts.

### Validation and books

Per-asset conservation and the balance-floor / negative-posting checks operate
on the full `AccountId` owner, so they are per subaccount and use each
subaccount's own policy. Book membership is scoped by **base account**: a book
that lists a base account (or matches its flags) admits all of that account's
subaccounts.

### Storage schema and migration

* `accounts` primary key becomes `(id, subaccount, version)`. `postings` gain a
  `subaccount` column and `idx_postings_owner` widens to
  `(owner, subaccount, asset, status)`. `transfer_accounts` gains `subaccount`
  in its key and index.
* The subaccount is an `i64`, so it stores directly in a `BIGINT` column with no
  cast. It is an opaque id: SQL compares it for equality alone, and never as a
  magnitude.
* A `002_subaccounts` migration adds the column, and a row that is already there
  defaults to `subaccount = 0`, the main account. The migration also rebuilds
  `accounts` / `transfer_accounts` for the widened primary keys, because SQLite
  cannot alter a primary key. `001_init.sql` is left intact. The in-memory store
  keys accounts by the composite `AccountId` directly.

### Positive Consequences

* One account can carry several independent balances. Each one is a full account
  record with its own policy, `list_subaccounts` finds it, and the shared base
  id attributes it.
* Balances are always presented per subaccount, so a main account and its
  subaccounts are never accidentally summed into one figure.
* Conservation, double-spend, and floor guarantees are unchanged; they simply
  key on the full `(id, sub)` owner.

### Negative Consequences

* Every content hash changes, because the canonical bytes of `AccountId` now
  fold the subaccount in, and the schema migrates. The data that is already
  stored upgrades in place to `subaccount = 0`.
* Accounts are append-only and the ledger deletes none. So a subaccount that is
  created and later closed leaves a permanent record of its versions and its
  inactive postings. The accounts and postings tables grow with the number of
  subaccounts ever created, and not with the number open now.
* `list_subaccounts` and any "open subaccounts" scan read all account rows today
  and filter in memory, so they pay for the closed subaccounts. A store with
  many historical subaccounts wants an index on the not-closed set.
* The base-id-vs-full-`AccountId` split (aggregate reads take `i64`, entity ops
  take `&AccountId`) has to be kept clear at call sites.

## Links

* Builds on [ADR-0001](0001-modified-utxo-signed-postings.md) (signed postings)
  and [ADR-0003](0003-dumb-storage-saga-recovery.md) (dumb storage).
* Usage: [doc/accounts.md](../accounts.md), [doc/glossary.md](../glossary.md).
