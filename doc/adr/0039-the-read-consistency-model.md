# The read consistency model, stated

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-16
* Targeted modules: documentation (`doc/architecture.md`, `doc/accounts.md`),
  `kuatia` (`ledger::balance` module documentation)
* Associated tickets/PRs: N/A

## Context and Problem Statement

A balance is a sum over the live set and no transaction wraps it. So a read
beside a concurrent commit is eventually consistent, and no document says so.

Every document implies a guarantee instead. The balance module says that
`balance` equals `balance_exact` "at rest" and never defines at rest.
`doc/accounts.md` gives the formula and says that no drift can appear, which is
true of the stored data and says nothing about two reads racing a write.
[ADR-0013](0013-cached-balance-projection.md) says correctness never depends on
the cache, which is the strongest statement anywhere and still not a
consistency model.

A person evaluating a ledger library asks this first. Leaving it to be inferred
from the code is the same as not answering.

Recommended future ADR 7 in `doc/adr/README.md` named this gap.

## Decision Drivers

* The answer must come from what the code does, and not from what the library
  would like to promise.
* It must distinguish the reads, because they do not behave alike. One is a
  single aggregate and another is several statements.
* It must say what a read does guarantee, so that "eventually consistent" is
  not read as "may return anything".
* No code changes. If the writing finds the guarantee weaker than the documents
  imply, that is a separate record and a separate change.

## Considered Options

#### Option 1: Leave it implied

**Pros:**

* Good, because nothing is written down that a later change could falsify.

**Cons:**

* Bad, because a reader infers a guarantee anyway, and the one most readers
  infer from "no stored balance field" is stronger than the one the code gives.

#### Option 2: State one guarantee for the whole read surface

**Pros:**

* Good, because it is one sentence a reader remembers.

**Cons:**

* Bad, because it is false in one direction or the other. Stated at the
  strength of `balance_exact` it over-promises for `balances`. Stated at the
  strength of `balances` it under-sells the aggregate the commit path relies
  on.

#### Option 3: State it per read, and state what every read does guarantee

**Pros:**

* Good, because it is accurate, and the differences are the part a caller needs
  to plan around.
* Good, because it names the floor every read shares: an answer comes from
  committed state, since a commit is one store transaction.

**Cons:**

* Bad, because it is a table and not a sentence, so a reader must find the row
  that applies.

## Decision Outcome

Chosen option: "Option 3", in `doc/architecture.md` under "What a Read
Guarantees", with the same statement on the balance module and a pointer from
`doc/accounts.md`.

What the code determines, and therefore what the documents now say:

| Read | Statements | What a concurrent commit can do |
|---|---|---|
| `balance_exact` | One exact aggregate | Nothing. It sees the state before the commit or after it |
| `balance`, `balance_as_of`, `turnover` | A cache-point read, then a folded tail | A commit between them reaches the second and not the first, so the answer can be an older state |
| `balances`, `holdings`, `list_subaccounts` | One per subaccount or asset | Each is its own instant, so one answer can mix instants |
| The paged reads | A page at a time | A commit during the paging can add a row behind the cursor or move one into a page already read |

The floor every read shares: it answers from committed state. A commit is one
store transaction ([ADR-0015](0015-atomic-storage-commit.md)), so no read sees
half of one. A posting is live or spent and never both, and a transfer is
recorded with every posting it created or with none.

The invariant stands: `balance` equals `balance_exact` once no commit is in
flight. That is what "at rest" meant, and it is now written out.

An application that needs two figures from one instant takes that above the
library. A read model off the event stream
([ADR-0005](0005-event-stream-vs-transfer-log.md)) is where a consistent
cross-account view belongs, because it can hold a snapshot and the ledger
cannot.

### Positive Consequences

* The question a reader asks first has an answer in the architecture chapter.
* The paged-read row is what the audit walk of
  [ADR-0038](0038-the-audit-walk.md) depends on, and the reason that walk is
  documented as point-in-time.

### Negative Consequences

* The guarantee is now a published contract, so a future change to the read
  path has to hold it or supersede this record.
* A reader who wanted one sentence gets a table.

## Links

* Answers recommended future ADR 7 in [README.md](README.md).
* States the guarantee around [ADR-0013](0013-cached-balance-projection.md) and
  [ADR-0023](0023-every-read-is-account-scoped.md).
* Explains why [ADR-0038](0038-the-audit-walk.md) is point-in-time.
