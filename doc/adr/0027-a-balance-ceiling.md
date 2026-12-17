# A balance ceiling: credits must not exceed debits

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-11
* Targeted modules: `kuatia-types` (`AccountFlags`, `Account`), `kuatia-core`
  (`validate`), `kuatia-storage`, `kuatia-storage-sql`
* Associated tickets/PRs: N/A

## Context and Problem Statement

[ADR-0012](0012-single-debit-must-not-exceed-credit-flag.md) left one gap in
its own negative consequences. The model holds no mirror constraint, which
would be a balance ceiling where credits must not exceed debits. A balance rule
was a floor alone, and that floor was zero.

So an account could say that its balance must not go negative, and no account
could say that its balance must not go positive.

The account at the boundary of the ledger is the one that wants it. It holds
the mirror of every unit of value inside the ledger, so its balance is negative
or zero. A positive balance there means the ledger handed out more value than
entered it, and nothing refused that.

TigerBeetle carries both flags, `debits_must_not_exceed_credits` and
`credits_must_not_exceed_debits`, and it needs two because it holds no sign. The
flag is how it learns which side the balance of an account stays on. Here the
sign already fixes that, so a second flag is a second rule and not a second
spelling of the first.

## Decision Drivers

* The boundary of the ledger needs a stated invariant, and today it has a
  convention.
* A guard must be strict. [ADR-0015](0015-atomic-storage-commit.md) says a
  stateful guard is re-checked inside the commit transaction.
* The cost of the flag must fall on the account that carries it, and on no other
  account.
* No stored bytes move. A flag lives in a bitfield that already round-trips.

## Considered Options

#### Option 1: Leave the gap, and let the application enforce the ceiling

**Pros:**

* Good, because nothing is added, and a boundary account is read for free.

**Cons:**

* Bad, because an application cannot enforce it. A ceiling needs the
  authoritative balance inside the commit transaction, which is exactly what the
  ledger holds and an application does not.

#### Option 2: A configurable ceiling value per account

**Cons:**

* Bad, because [ADR-0012](0012-single-debit-must-not-exceed-credit-flag.md)
  removed the configurable floor for the same reason, and a ceiling has no
  better claim. A limit above zero is a credit line, and that belongs to the
  application.
* Bad, because a value needs a column and a migration, where a flag needs
  neither.

#### Option 3: A mirror flag, `CREDIT_MUST_NOT_EXCEED_DEBIT`, as a balance rule

Bit 4 of `AccountFlags`, which was `RESERVED_4`. The projected balance of an
account that carries it must not go positive.

**Pros:**

* Good, because it reuses the `AccountFlags` round-trip, so there is no column
  and no migration.
* Good, because the two bounds are independent bits, so the ceiling costs no
  change to the floor and to nothing that reads it.
* Good, because the enforcement points are the ones the floor already uses, so
  there is one place to read and one place to break.

**Cons:**

* Bad, because an account that carries it is read with one exact aggregate
  inside the commit transaction. A boundary account was free to touch before.

## Decision Outcome

Chosen option: **Option 3**.

The ceiling is a rule on the balance alone, and not on a posting. The floor
forbids a negative posting as well as a negative balance, because such a
posting is the overdraft itself. There is no mirror of that. A positive posting
is what every credit creates, so an account that could hold none could never
receive value at all.

Both flags together are refused, by `Ledger::create_account`. The reason is not
TigerBeetle's, which reads the flag to learn the normal side of an account and
is left undecided by two. Here the asymmetry does it. The floor forbids a
negative posting as well as a negative balance, and the ceiling forbids a
positive balance. So an account with both could hold no posting of either sign,
and it could take part in no transfer. A balance pinned at zero sounds like a
clearing account, and it is an inert account. `LedgerError::ConflictingBalanceConstraints`
says so at creation, and does not let every later transfer fail.

Enforcement follows [ADR-0015](0015-atomic-storage-commit.md) and sits beside
the floor:

* `kuatia-core` step 8 of `validate_and_plan` checks the projected balance in
  both directions. `floor_balance_keys` becomes `constrained_balance_keys` and
  names the accounts with either flag, so the loader, its under-fetch guard and
  the check read one filter.
* The store re-checks it inside the commit transaction, in `InMemoryStore` and
  in the SQL backends, as `CommitRejection::SurplusExceeded`.
* The ledger maps that to `ValidationError::SurplusExceeded`.

No migration. `accounts.flags` already holds the bit, the canonical preimage
already hashes `flags.bits()`, and every account written before this has bit 4
clear. So `CANONICAL_VERSION` does not move and no stored hash changes.

### Positive Consequences

* A boundary account can state the invariant it always had: the ledger must
  never owe value to the outside world.
* A transfer that would leave a ceiling account holding value is refused, and
  refused inside the commit transaction as well as at validate time.
* The system range of `AccountFlags` keeps three reserved bits.

### Negative Consequences

* An account that carries the ceiling costs one exact aggregate over its live
  set inside the commit transaction. The cached projection must not serve it
  ([ADR-0013](0013-cached-balance-projection.md), item 6). On a boundary account
  that set is the largest in the ledger, and
  [ADR-0026](0026-mint-the-offset-for-an-unfloored-account.md) makes it grow
  faster. Compaction is the mitigation, and a commit does not trigger one, so a
  ceiling account that nothing reads needs a `compact` call.
* The flag is not retrofittable to an account that already holds a positive
  balance. The public API moves lifecycle bits alone, and a transition that
  added this one would leave an account in breach of its own rule.
* A reader now has two flags to learn where one stood, and the asymmetry
  between them is real. One bounds a posting and a balance, and the other
  bounds a balance. That asymmetry is also why the pair is refused, which is a rule a
  reader has to learn rather than derive.
* A clearing account whose balance must net to zero in every entry is still not
  expressible. It would need a floor that bounds the balance and not the
  posting, and nothing asks for one yet.

## Links

* Closes the gap recorded in the negative consequences of
  [ADR-0012](0012-single-debit-must-not-exceed-credit-flag.md), and supersedes
  nothing.
* Enforced where [ADR-0015](0015-atomic-storage-commit.md) puts a stateful
  guard, and mapped in the table of
  [ADR-0014](0014-commit-safety-map.md).
* Constrained by [ADR-0013](0013-cached-balance-projection.md), which forbids
  the commit path from reading the cache.
* Costs more under
  [ADR-0026](0026-mint-the-offset-for-an-unfloored-account.md).
* Background: [accounts.md](../accounts.md).
