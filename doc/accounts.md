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
| `flags` | `AccountFlags` | Lifecycle (`FROZEN`, `CLOSED`, `INFLIGHT`), the two balance bounds, the declared normal side (`CREDIT_NORMAL`), and user-defined bits |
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
width is what caps the subaccount at `SUB_BITS`. See ADR-0009.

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

A bound states which leg an entry may create on the account, and nothing else:

| State | Creates a debit leg | Creates a credit leg | Pays or absorbs by |
|-------|---------------------|----------------------|--------------------|
| default (no flag) | yes | yes | consuming its credit legs, then minting the rest |
| `DEBIT_MUST_NOT_EXCEED_CREDIT` | no | yes | consuming its credit legs, or failing |
| `CREDIT_MUST_NOT_EXCEED_DEBIT` | yes | no | consuming its debit legs, or failing |
| floor with ceiling | refused at creation | refused at creation | n/a |

The balance bound follows from the rule, and no balance read enforces it.

`DEBIT_MUST_NOT_EXCEED_CREDIT` forbids a created debit leg. So every live
posting the account owns is a credit leg, whose magnitude is never negative, and
their sum cannot fall below zero. The account pays by consuming those legs and
taking back the change, and it fails with `InsufficientFunds` when they do not
cover the debit.

`CREDIT_MUST_NOT_EXCEED_DEBIT` is the exact mirror. It forbids a created credit
leg, so the account owns debit legs only and its balance cannot rise above zero.
Set it on the account at the boundary of the ledger. It says that the ledger
must never owe value to the outside world, so no transfer can take out more than
went in.

A withdrawal is the case that rule exists for. It does not credit the boundary
account: it consumes the debit leg the account issued and returns the remainder
as a smaller debit leg. A withdrawal of 200 against a boundary at -1000 consumes
the 1000 and creates 800, so the account ends at -800 and holds no credit leg.
Past what it issued there is nothing left to consume, and the entry is refused.

An account with no flag consumes the credit legs it holds and mints one debit leg
for whatever they do not cover. That is how value enters the ledger: an account
with nothing to spend mints the whole debit, and the envelope conserves value as
zero against zero.

So an entry proves its own correctness. Conservation is checkable from the
content of the envelope, and the one fact that content cannot carry, whether the
consumed rows were live, is settled by the claiming delete inside the commit
transaction. See [ADR-0034](adr/0034-a-bound-is-a-rule-about-a-leg.md).

`Ledger::create_account` refuses the floor beside the ceiling, as
`LedgerError::ConflictingBalanceConstraints`. The pair forbids both created legs,
so such an account could create no leg at all and could take part in no entry.

The convenience constructors `Account::debit_must_not_exceed_credit(id)` and
`Account::credit_must_not_exceed_debit(id)` name the invariant directly, and
`forbids_overdraft()` and `forbids_surplus()` report it. There is no bounded
"credit line" floor and no bounded ceiling. The application above the ledger
enforces a limit if it needs one. An earlier record held that a ceiling cannot
bound a leg, and
[ADR-0034](adr/0034-a-bound-is-a-rule-about-a-leg.md) reverses that.

## The declared normal side

`AccountFlags::CREDIT_NORMAL` states that an account is normally net credited.
It enforces nothing, it conflicts with no bound, and it is the one flag a report
reads rather than a guard. Debit normal is the default, which is the flag unset.

A balance names the side it stands on, because an amount carries its direction
and `checked_net` subtracts a debit from a credit. That is the arithmetic a bound
and a conservation sum need, and not how a report reads. A chart of accounts states every balance
as a positive figure on the account's own normal side. It states a figure on the
other side as a contra balance.

`Ledger::balance_in_normal_side(account, asset)` orients it. A credit-normal
account is returned as it stands, and a debit-normal account is negated. So a
boundary account that mints its debits states 500 where `balance` says -500. A
figure that comes back negative from that read is a contra balance.

The flag is not the [`Direction`](glossary.md#direction) of an amount. A
direction names one leg or one balance, and a credit-normal account still takes
debit legs. See
[ADR-0025](adr/0025-an-account-declares-its-normal-side.md).

## The turnover

`Ledger::turnover(account, asset)` returns the gross debit and the gross credit
of one account over its whole history. A balance says where an account stands,
and only the turnover says how much passed through it. An account that took in
10000 and paid out 10000 stands at zero, and it is not idle. Both totals are
magnitudes and neither ever falls.

It counts what the account transacted and not which postings carried it. Change
counts on neither side, a compaction counts as nothing, and value routed through
an account counts on both. Change is what names its own owner as its payer, and
that marker is what tells it from a leg the account issued. A cache point stores
the pair beside the balance, so the read costs what the balance read costs and
stays bounded by one account. See
[ADR-0026](adr/0026-the-turnover-of-an-account.md).

A reversal records flow on both sides, because value moved a second time. It
moves once per account, so the gross of a reversal is its net: the account that
gets value back records that much credit, and the account that gives it back
records that much debit. Nothing cancels, and neither total falls. A reversal
re-creates a leg the original consumed and names no payer on it, which is the
shape of a minted leg, so the envelope carries a marker and the fold reads it
([ADR-0039](adr/0039-a-reversal-records-its-flow.md)).

The commit transaction reads no balance. A bound follows from the legs the
account can own, which the pure core settles from the envelope alone, so the
only state a commit reads is the account head and whether the rows it claims
were live. The delete of a consumed live row is the atomic single-winner claim,
so nothing can consume a posting twice. See
[accounting-mapping.md](accounting-mapping.md) and the ADR at
[adr/0012-atomic-storage-commit.md](adr/0012-atomic-storage-commit.md).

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
[ADR-0028](adr/0028-the-metadata-of-an-account-can-change.md).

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
`Display`, its checked arithmetic, or `minor_units()` (ADR-0018). The asset must
be registered, because an unregistered one has no precision to report at.

`balance_as_of(account, asset, as_of)` answers the same question at a past
instant. It folds only the transfers that committed up to `as_of` onto the
newest cache point at or before it (ADR-0011). `as_of` is a commit instant in
unix milliseconds and not a value date.

The commit clock watermarks the cache points that a read folds against. So an
entry that a [value date](transfers.md#booking-date-and-value-date) backdates
still lands at the instant of its commit. A past balance cannot come from the
postings themselves, because a posting carries no timestamp.

## Account Types in Practice

The two flags divide accounts into three kinds. Intent is a matter of how you
use the account, not a distinct type. A wallet, a boundary and a system account
are all intents, not types.

### Accounts that forbid overdraft (`DEBIT_MUST_NOT_EXCEED_CREDIT`)

These hold credit postings only, and their balance cannot go negative. Use them
for an end-user wallet, a merchant account, and any account that must never
spend value it does not hold. Construct one with
`Account::debit_must_not_exceed_credit(id)`.

A debit of one reads the credit legs it holds, largest first, and returns any
change. The store answers that prefix and not the whole live set (ADR-0037).
Short of the debit, the entry is refused.

### Accounts that forbid a surplus (`CREDIT_MUST_NOT_EXCEED_DEBIT`)

These hold debit postings only, and their balance cannot go positive. Use one at
the boundary of the ledger, where value enters and leaves. Construct one with
`Account::credit_must_not_exceed_debit(id)`.

It issues value by taking a debit leg, and it takes value back by consuming one.
So a deposit grows its issuance and a withdrawal shrinks it, and it can never
give back more than it issued.

### Accounts that permit overdraft (default)

An ordinary `Account::new(id)` is unbounded in both directions. This covers:

- **Issuance and system balance**: a revenue, COGS or fee account, or an
  internal account that carries the counter-entry.
- **Credit-like accounts**: an account whose balance can go below zero. The
  ledger enforces no upper bound on the overdraft. A specific credit limit is
  the application's responsibility.
- **A boundary with no stated ceiling**: add `CREDIT_MUST_NOT_EXCEED_DEBIT` when
  the balance must stay below zero.

Such an account consumes the credit legs it holds and mints a debit leg for
whatever they do not cover. So it nets its own set down as it pays, and the
debit legs it mints are what nothing consumes. `ledger.compact(account, asset)`
folds that set into one posting of its net sum, and a balance read compacts on
its own once the set is past `compaction_threshold`. The fold moves no money.
See [ADR-0021](adr/0021-compaction-of-an-accounts-live-postings.md) and the
compaction section of [architecture.md](architecture.md#compaction).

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
