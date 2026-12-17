# Accounts

## Overview

An account is a versioned entity that owns postings. The ledger never stores a
balance. It always computes one from the postings of a given (account, asset)
pair. `balance()` sums the live postings, which are the postings in the live
index. It excludes a spent posting, because a spent posting stays only in the
immutable table.

## Structure

| Field | Type | Description |
|-------|------|-------------|
| `id` | `AccountId { id: i64, sub: i64 }` | Stable identity: a base id plus a subaccount (`sub = 0` is the main account) |
| `version` | `u64` | Starts at 1, increments on every mutation |
| `flags` | `AccountFlags` | Lifecycle (`FROZEN`, `CLOSED`, `INFLIGHT`), the three balance bounds, the declared normal side (`CREDIT_NORMAL`), and user-defined bits |
| `book` | `BookId` | Book this account belongs to |
| `metadata` | `Metadata` | `BTreeMap<String, Vec<u8>>` for free-form data |

## Subaccounts

An `AccountId` is a base `id` plus a `sub`. `sub = 0` is the account's main
account. A non-zero `sub` is a subaccount of the same base id.

Each `(id, sub)` is a full account record with its own flags, book, version and
lifecycle. The ledger creates, versions, freezes and closes it exactly like any
other account. A subaccount can forbid overdraft while its base account permits
it, or the reverse, because every check keys on the full `AccountId`.

Subaccounts partition one owner's holdings into several balances, and a caller
can address each one. They serve as sub-ledgers, earmarks and reservations, and
they need no unrelated top-level account. `AccountId` has these helpers:
`new(id)` for the main account, `with_sub(id, sub)`, `base()` for the main
account of an id, and `is_main()`.

A public function that names an account takes what the caller holds, and never
demands an `AccountId`. It accepts the id, a reference to one, an `Account` row,
or a base `id` as a plain `i64`. It also accepts an `(id, sub)` pair, or the
account code as a string. A code is parsed, so it reaches a call that returns a `Result` and a
builder verb whose `build` is fallible. It does not reach `Account::new`, which
stays infallible. The `Store` traits keep a concrete `&AccountId`, because
`Ledger` holds `Arc<dyn Store>` and a generic trait method is not object safe.

`AccountId` also has an IBAN-style string form through `Display` and `FromStr`.
It is a fixed 20 characters: an 18-character base-36 body, then two ISO 7064
mod-97 check digits at the end. There is no country code. An example is
`KUJL QEL8 IX2X GTBK 4425`.

The body packs the base id, which is 63 bits, and the subaccount, which is
`SUB_BITS` bits, into one 93-bit value. A keyed format-preserving permutation
then runs over that value before the encode step, and the parse step inverts the
permutation. So a code does not reveal the raw ids. The key is a global seed
with a default, and `set_id_seed` configures it.

A parse validates the checksum, so the ledger rejects a mistyped identifier.
This is obfuscation and not security, because the seed decodes it. The form is
for display and for routes only, and storage keeps the two `i64` legs. The fixed
width is what caps the subaccount at `SUB_BITS`. See ADR-0010.

The ledger always reports a balance per subaccount and never sums balances
across subaccounts:

- `balance(account, asset)` reads exactly one subaccount.
- `balances(account, asset, sub)` returns one entry per non-closed subaccount.
  `sub = None` spans all of them, and `Some(s)` filters to one.
- `list_subaccounts(account)` lists the non-closed subaccounts of a base id.

A base account does **not** roll up its subaccounts. There is deliberately no
API that sums across them. An aggregate read takes a base `id: i64` plus an
optional subaccount filter, as `get_postings_by_account` and
`get_transfers_for_account` do. An exact entity operation names one
account. Book membership has the base account as its scope, so a book that lists
a base account admits every subaccount of that account. See
[adr/0007-subaccounts.md](adr/0007-subaccounts.md).

## Balance constraint

An account carries one balance rule, and its flags hold that rule:

| State | Balance | Debit legs |
|-------|---------|------------|
| default (no flag) | unbounded in both directions | yes |
| `DEBIT_MUST_NOT_EXCEED_CREDIT` | `>= 0` | no |
| `CREDIT_MUST_NOT_EXCEED_DEBIT` | `<= 0` | yes |
| `BALANCE_MUST_NET_TO_ZERO` | `== 0` | yes |
| floor with ceiling | refused at creation | n/a |
| clearing rule with either bound | refused at creation | n/a |

By default an account is unbounded. It proves nothing when it is debited. So
resolve creates one debit leg for the whole debit, and it consumes none of the
credit postings the account holds (ADR-0026). The ledger records the transfer if
it conserves value per asset.

`DEBIT_MUST_NOT_EXCEED_CREDIT` forbids that. The account's debits must never
exceed its credits, so its balance must not go negative and it must not take a
debit leg. Validation rejects any transfer that creates a debit leg on such an
account, and any transfer that projects its balance below zero. Such an account
is also the only one resolve selects postings for, so it is the only one that
can fail with `InsufficientFunds`.

`CREDIT_MUST_NOT_EXCEED_DEBIT` is the mirror, and it is a ceiling at zero. The
account's credits must never exceed its debits, so its balance must not go
positive. Set it on the account at the boundary of the ledger. It says that the
ledger must never owe value to the outside world, so no transfer can take out
more than went in.

The ceiling bounds the balance alone, and not a posting. A credit leg is what
every credit creates, so an account that could hold none could never receive
value at all.

`BALANCE_MUST_NET_TO_ZERO` is the clearing rule, and it bounds the balance at
exactly zero. Set it on a clearing or a suspense account, where value passes
through and must not settle. An entry that would leave any value behind is
refused as `NotCleared`.

Like the ceiling, the clearing rule bounds the balance and never a posting. That
is what lets value pass through the account at all. A credit in and a debit out
net to zero, and one transfer writes both, because the movements of one transfer
are simultaneous. A single movement into a clearing account is always refused,
so a caller routes value through it and never parks value in it. See
[ADR-0033](adr/0033-a-clearing-account-nets-to-zero.md).

`Ledger::create_account` refuses two combinations.

The floor with the ceiling is `LedgerError::ConflictingBalanceConstraints`. A
balance pinned at zero sounds like a clearing account, and the asymmetry above
makes it an inert one. The floor forbids a debit leg too, so such an account
could hold no posting of either side. It could take part in no transfer. The
clearing rule is the flag for that intent, and it is why the pair stays refused.

The clearing rule beside either bound is `LedgerError::RedundantBalanceConstraint`.
The pair is redundant, and not contradictory. Each bound permits a range on one
side where the clearing rule permits one point. So the bound could never reject
anything, and a reader would still take it for a live rule.

The convenience constructors `Account::debit_must_not_exceed_credit(id)`,
`Account::credit_must_not_exceed_debit(id)` and
`Account::balance_must_net_to_zero(id)` name the invariant directly, and
`forbids_overdraft()`, `forbids_surplus()` and `must_net_to_zero()` report it.
There is no bounded "credit line" floor and no bounded ceiling. The application
above the ledger enforces a limit if it needs one. See
[ADR-0027](adr/0027-a-balance-ceiling.md).

## The declared normal side

`AccountFlags::CREDIT_NORMAL` states that an account is normally net credited.
It enforces nothing, it conflicts with no bound, and it is the one flag a report
reads rather than a guard. Debit normal is the default, which is the flag unset.

A signed balance is a net credit position, because a credit leg signs positive
and a debit leg signs negative. That is the arithmetic a bound and a conservation
sum need, and not how a report reads. A chart of accounts states every balance
as a positive figure on the account's own normal side. It states a figure on the
other side as a contra balance.

`Ledger::balance_in_normal_side(account, asset)` orients it. A credit-normal
account is returned as it stands, and a debit-normal account is negated. So a
boundary account that mints its debits states 500 where `balance` says -500. A
figure that comes back negative from that read is a contra balance.

The flag is not the [`Side`](glossary.md#side) of a posting. A `Side` names one
leg, and a credit-normal account still takes debit legs. See
[ADR-0031](adr/0031-an-account-declares-its-normal-side.md).

## The turnover

`Ledger::turnover(account, asset)` returns the gross debit and the gross credit
of one account over its whole history. A balance says where an account stands,
and only the turnover says how much passed through it. An account that took in
10000 and paid out 10000 stands at zero, and it is not idle. Both totals are
magnitudes and neither ever falls.

It counts what the account transacted and not which postings carried it. Change
counts on neither side, a compaction counts as nothing, and value routed through
a clearing account counts on both. A cache point stores the pair beside the
balance, so the read costs what the balance read costs and stays bounded by one
account. See [ADR-0032](adr/0032-the-turnover-of-an-account.md).

The commit transaction re-checks a bound over the live rows that survive the
spend, so the check is strict and not best-effort. An account with neither flag
is not read there at all. Double-spend safety comes
from the same transaction. The delete of a consumed live row is the atomic
single-winner claim, so nothing can consume a posting twice. See
[accounting-mapping.md](accounting-mapping.md) and the ADR at
[adr/0015-atomic-storage-commit.md](adr/0015-atomic-storage-commit.md).

## Lifecycle

An account follows a three-state lifecycle, and flags control it:

```
Created (v1) → Frozen (v2) → Unfrozen (v3) → Closed (v4)
                  ↑               │
                  └───────────────┘
```

| Operation | Precondition | Effect |
|-----------|-------------|--------|
| `freeze(id)` | Not closed | Sets `FROZEN` flag, increments version |
| `unfreeze(id)` | Frozen | Clears `FROZEN` flag, increments version |
| `close(id)` | Zero live postings | Sets `CLOSED` flag, increments version |
| `set_metadata(id, map)` | Not closed, not a hold | Replaces `metadata`, increments version |

- A **frozen** account rejects every transfer, both a debit and a credit.
- A **closed** account rejects every transfer, and nothing can reopen it.
- A close needs zero live postings for every asset.

A metadata change is the fourth operation of the same shape, and it is the one
that changes no rule. The ledger stores the map and never reads it, so nothing
about a balance or a guard moves. A frozen account accepts it, because a freeze
bars a transfer and recording why the account was frozen is not one. A closed
account refuses it, because `CLOSED` is terminal. A holding account of an
inflight transaction refuses it as `LedgerError::InflightMetadataIsFixed`: its
map carries the leg table and the deadline that `expire_due` reads back, so a
replacement would move a deadline that cannot drift. See
[ADR-0035](adr/0035-the-metadata-of-an-account-can-change.md).

The whole map is replaced and not merged. A caller that wants to add one key
reads the account first, which is what the version chain already asks of any
caller.

## Append-Only Versioning

The ledger never modifies an account in place. Each mutation appends a new
version:

```
Version 1: { flags: DEBIT_MUST_NOT_EXCEED_CREDIT, metadata: {} }        ← created
Version 2: { flags: DEBIT_MUST_NOT_EXCEED_CREDIT | FROZEN, ... }        ← frozen
Version 3: { flags: DEBIT_MUST_NOT_EXCEED_CREDIT, ... }                 ← unfrozen
Version 4: { flags: DEBIT_MUST_NOT_EXCEED_CREDIT, metadata: {owner} }   ← retagged
```

The store enforces `version_new == version_current + 1`, which prevents a gap
and prevents an overwrite. `account_history(id)` queries the full history, and
each version carries the metadata it was written with. So a version number
counts every change to the account and not the lifecycle changes alone.

## Snapshot Pinning

A transfer can carry `AccountSnapshotId` values. Each one is a pair of
`(AccountId, snapshot_hash)`, and it records the account version that the
transfer validated against.

During validation, when snapshots are present, the ledger hashes the current
account state and compares the two. A mismatch produces
`AccountVersionMismatch`. This prevents a TOCTOU race, where something mutates
an account between the load and the apply.

`commit()` fills in the snapshots when a caller provides none.

## Subaccounts and balances

A base id plus an `i64` **subaccount** identifies an account, written as
`AccountId { id, sub }`. `sub = 0` is the main account. Each `(id, sub)` is its
own record with its own flags, book and version, so a subaccount is a full
account that shares a base id.

Subaccounts are how one account holds many concurrent inflights. An inflight
hold is a subaccount of its destination, keyed by a value that the trade
derives. See [adr/0007-subaccounts.md](adr/0007-subaccounts.md).

The ledger reports a balance **segregated per subaccount** and never sums
balances across subaccounts:

- `balance(account, asset)` reads one subaccount.
- `balances(account, asset, sub)` returns one entry per non-closed
  subaccount. `sub = None` spans all of them, and `Some(s)` filters to one. It
  excludes a closed subaccount.
- `list_subaccounts(account)` lists the non-closed subaccounts of a base
  account.

## Balance Computation

The ledger computes the balance for an (account reference, asset) pair like
this:

```
balance(account, asset) = sum(p.value for p in postings
                              where p.owner == account
                              and   p.asset == asset
                              and   p.is_live)
```

There is no stored balance field. So no drift can appear between the balance and
the postings under it.

`balance_exact` is that sum, as one statement, so a concurrent commit cannot
split it. `balance` is the cached read: the closest cache point plus the tail
folded onto it, which is two statements, so it can answer from a slightly older
instant than the newest commit. Both answer from committed state, and they agree
once no commit is in flight. See [what a read
guarantees](architecture.md#what-a-read-guarantees).

A read returns an [`Amount`](glossary.md#amount). The asset travels with the
value, so a caller that holds two balances of different assets cannot add them.
The money type underneath is not public. A caller gets the amount's own
`Display`, its checked arithmetic, or `minor_units()` (ADR-0021). The asset must
be registered, because an unregistered one has no precision to report at.

`balance_as_of(account, asset, as_of)` answers the same question at a past
instant. It folds only the transfers that committed up to `as_of` onto the
newest cache point at or before it (ADR-0013). `as_of` is a commit instant in
unix milliseconds and not a value date.

The commit clock watermarks the cache points that a read folds against. So an
entry that a [value date](transfers.md#booking-date-and-value-date) backdates
still lands at the instant of its commit. A past balance cannot come from the
postings themselves, because a posting carries no timestamp.

## Account Types in Practice

The single flag divides accounts into two kinds. Intent is a matter of how you
use the account, not a distinct type. A wallet, a boundary and a system account
are all intents, not types.

### Accounts that forbid overdraft (`DEBIT_MUST_NOT_EXCEED_CREDIT`)

These hold credit postings only, and their balance cannot go negative. Use them
for an end-user wallet, a merchant account, and any account that must never
spend value it does not hold. Construct one with
`Account::debit_must_not_exceed_credit(id)`.

This is the only kind resolve selects postings for. A debit of one reads its
live set, consumes credit postings largest-first, and returns any change.

### Accounts that permit overdraft (default)

An ordinary `Account::new(id)` is unbounded in both directions. This covers:

- **Issuance and system balance**: a revenue, COGS or fee account, or an
  internal account that carries the counter-entry.
- **Ledger boundary**: the counterparty of the transfer that brings value into
  the ledger or takes it out. It takes on a negative balance to offset the value
  that the ledger credits elsewhere. This is normal and not a bug. Add
  `CREDIT_MUST_NOT_EXCEED_DEBIT` to state that its balance must stay there.
- **Credit-like accounts**: an account whose balance can go below zero. The
  ledger enforces no upper bound on the overdraft. A specific credit limit is
  the application's responsibility.

Such an account collects postings that nothing consumes. Resolve never selects
for it, so its own debits add a debit leg and spend no credit one. That is the
path by which value enters and leaves the ledger, and it reads no live set at
all. Its live set grows with every transfer that touches it. `ledger.compact(account, asset)` folds that set into one posting of its net sum, and a balance read compacts on its own once the set is past `compaction_threshold`. The fold moves no money. See [ADR-0024](adr/0024-compaction-of-an-accounts-live-postings.md) and the compaction section of [architecture.md](architecture.md#compaction).

### Clearing accounts (`BALANCE_MUST_NET_TO_ZERO`)

Value passes through and settles in none of it. Use one for a suspense account,
a settlement account, or any point a payment routes through on its way
somewhere. A transfer credits it and debits it at once, so a caller routes value
and never parks it. Construct one with
`Account::balance_must_net_to_zero(id)`.

Its balance is always zero, so only `turnover` says it did anything.

## Accounts carry no accounting class

There is no asset, liability, equity, income or expense dimension on an account.
The [structure table](#structure) above is the whole record, and no field
classifies it. So the ledger cannot group accounts the way a balance sheet or a
profit-and-loss statement does. Those are the reports this blocks, and the only
ones. A trial balance is a flat list of every account's balance, so it needs a
read across accounts rather than a class.

A class that something only reports on fits in `metadata`, which the ledger
stores and never interprets. A class that the ledger has to enforce fits better
in one of the user-defined `AccountFlags` bits. A book policy can gate
participation on a flag, and it cannot gate on metadata. The [retail
example](examples/retail.md) marks its revenue and warehouse accounts that way.

> Classical accounting's "asset" names a class of account. Kuatia's
> [`Asset`](glossary.md#asset) names a currency or a commodity. The two senses
> are unrelated.
