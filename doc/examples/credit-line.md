# An exchange on a credit line

A desk that does not trade with the money it holds. It submits orders to a
liquidity provider against a revolving credit line of 1,000,000 EUR, takes
delivery of the coin when the provider sends it, and wires the euros days later.

[A Bitcoin exchange](exchange.md) is the simpler desk: it owns the fiat it posts
and the coin it sells, so custody against claims is the whole model. This chapter
adds the four things a credit relationship brings:

- a credit limit, which no flag in this ledger expresses;
- a reservation over a customer balance and that limit at the same time;
- a settlement that runs over days and can bounce;
- a coin receivable, which is value the desk owns and does not hold.

The program is `crates/kuatia/examples/credit_line.rs`. Run it with
`cargo run -p kuatia --example credit_line`. Its invariants are tests in
`crates/kuatia/tests/credit_line.rs`.

## Three questions, not two

The exchange chapter asks where the value sits and who is owed it. A desk on a
credit line asks a third: how much of the facility is still free. The accounts
answer one question each.

| Group | Accounts | Flags | What it answers |
|---|---|---|---|
| Custody | `bank_p`, `lp_btc_receivable`, `hot_wallet`, `cold_wallet` | `DEBIT_MUST_NOT_EXCEED_CREDIT` | Where the value is. A receivable is value the provider owes, so it sits here and not in a wallet |
| Claims | `alice`, `bob`, `lp_eur_payable` | floored and `CREDIT_NORMAL` | What the desk owes. The provider is a creditor like a customer is |
| Capacity | `credit_available`, `credit_utilized` | floored | How much of the facility is free. Euros that are not money |
| Boundaries | `bank`, `chain`, `claims`, `lp`, `facility` | none | Where value enters and leaves. Each carries the mirror, so each must go negative |

BTC is priced at 100,000 EUR throughout, so every figure is checkable by eye.

```mermaid
graph LR
    bank(("bank"))
    chain(("chain"))
    claims(("claims"))
    lp(("lp"))
    facility(("facility"))

    subgraph "Custody"
        bankp["bank_p"]
        recv["lp_btc_receivable"]
        hot["hot_wallet"]
        cold["cold_wallet"]
    end

    subgraph "Claims"
        alice["alice"]
        bob["bob"]
        payable["lp_eur_payable"]
    end

    subgraph "Capacity"
        avail["credit_available"]
        used["credit_utilized"]
    end

    bank -->|"the wire"| bankp
    claims -->|"the claim on the wire"| alice
    claims -->|"the claim on the coin"| alice
    facility -->|"the limit"| avail
    alice -->|"the order pays"| payable
    avail -->|"the order takes capacity"| used
    lp -->|"the coin it owes"| recv
    recv -->|"delivery"| hot
    hot -->|"sweep"| cold
    bankp -->|"settlement: cash out"| bank
    payable -->|"settlement: debt out"| lp
    used -->|"settlement: capacity back"| avail
    alice -->|"withdrawal"| claims
    hot -->|"withdrawal"| chain
```

## The limit is capacity, not a rule

Both balance bounds in this ledger sit at zero
([ADR-0034](../adr/0034-a-bound-is-a-rule-about-a-leg.md)). There is no flag for
a ceiling of 1,000,000. So a limit of 1,000,000 is 1,000,000 EUR of capacity,
credited one time from the `facility` boundary into an account that forbids
overdraft:

```text
facility -> credit_available   1,000,000.00 EUR   "facility-open"
```

`credit_available` cannot create a debit leg, so it cannot hand out capacity it
does not hold. That is the whole enforcement. No order reads a balance to decide
whether it fits, and the decision is the same atomic claim on a posting that
every payment makes.

The authorized limit is the mirror the boundary carries, so the identity the
brief asks for is per-asset conservation:

```text
available + repaying + reserved + utilized == authorized == -balance(facility)
```

Nothing enforces that line, and nothing can break it either. `report_credit` in
the program asserts it at every step, and a failure there means an entry was
wrong, not that a limit was exceeded.

The four parts are four reads, and each one is bounded by one account:

| Part | Read |
|---|---|
| Available | `balance(credit_available)` |
| Repaying | the holds of `credit_available`, which is a settlement in flight |
| Reserved | the holds of `credit_utilized`, which is an order not yet filled |
| Utilized | `balance(credit_utilized)` |

A hold is a subaccount, and no read ever sums a subaccount into its parent
([ADR-0007](../adr/0007-subaccounts.md)). So the posted part and the reserved
part cannot double count each other.

A limit change is a transfer on the boundary. A raise credits
`credit_available`, and a cut debits it. A cut larger than the unused capacity is
refused by the floor, which is what "account for existing obligations" means
here. The old limit stays in the log, because the log is append-only.

## The four entry shapes

### A deposit is one entry with two movements

```text
bank   -> bank_p   10,000.00 EUR
claims -> alice    10,000.00 EUR
```

Two things become true at once: the cash is at Bank P, and the desk owes Alice.
Each is a credit, so each needs its own boundary debit. Half of this entry would
be a lie in either direction.

### An order reserves two things in one transaction

```text
alice            -> lp_eur_payable      5,000.00 EUR
credit_available -> credit_utilized     5,000.00 EUR
lp               -> lp_btc_receivable       0.05 BTC
claims           -> alice                   0.05 BTC
```

That is the trade as it looks once it is filled. `authorize` rewrites every
destination to its own holding account and commits the result, so one transaction
parks Alice's euros, the capacity, the coin the provider will owe, and the coin
Alice will own ([inflight holds](../inflight.md)). A short customer balance or
short capacity refuses the whole order, and nothing is parked.

| Outcome | Call |
|---|---|
| Full fill | `confirm_all` |
| Partial fill | `confirm` of part of each leg, then `void` of the rest |
| Rejection or cancellation | `void` |
| No answer yet | nothing. The hold is the record |
| No answer ever | `authorize_until`, then `expire_due(now)` |

```mermaid
stateDiagram-v2
    [*] --> Reserved: authorize
    Reserved --> Reserved: confirm (partial fill)
    Reserved --> Filled: confirm_all
    Reserved --> Released: void (rejected or cancelled)
    Reserved --> Released: expire_due (no answer)
    Filled --> [*]
    Released --> [*]
```

A drafted coin claim sits in a hold on Alice's own account, so it is segregated
from the coin she owns and no report counts it twice. The same holds for the
receivable.

### A settlement is three legs with three triggers

```text
bank_p          -> bank               4,000.00 EUR   cash out
lp_eur_payable  -> lp                 4,000.00 EUR   obligation out
credit_utilized -> credit_available   4,000.00 EUR   capacity back
```

They go into one hold and confirm separately. The wire landing confirms the first
two. The provider restoring the facility confirms the third, days later. While
the hold is open:

- the cash has left `bank_p` and sits in a hold on the `bank` boundary, which is
  the funds in transit;
- the obligation has left `lp_eur_payable`, so a second settlement of the same
  obligation finds it gone and is refused;
- the capacity sits in a hold on `credit_available`, so it is neither free nor
  utilized, which is the repayment in progress.

New orders keep working, because only the settled slice is parked.

```mermaid
stateDiagram-v2
    [*] --> Reserved: authorize
    Reserved --> Paid: confirm (the wire landed)
    Paid --> Closed: confirm (the facility is restored)
    Reserved --> Returned: void (the wire bounced)
    Reserved --> Returned: expire_due (no confirmation)
    Closed --> [*]
    Returned --> [*]
```

A bounce needs no compensating entry. The void returns the cash to `bank_p`, the
obligation to the payable, and the capacity to utilized, because nothing was ever
paid.

### A delivery touches no euros

```text
lp_btc_receivable -> hot_wallet   0.03 BTC
hot_wallet        -> cold_wallet  0.065 BTC
```

The coin entered the ledger as a receivable when the order filled, so a delivery
converts a receivable into custody and crosses no boundary. It cancels no debt
and restores no capacity, which is the provider's side of the agreement and not
the desk's. A customer coin claim does not move for any of it: ownership is a
claim, and custody is a location.

A withdrawal is the deposit in reverse, held. `alice -> claims` with
`hot_wallet -> chain`, confirmed when the transaction is broadcast and voided
when it is not. A hot wallet that is too cold refuses the authorize before
anything is broadcast, which is the liquidity policy as a balance bound.

## How the books evolve

The euro side, in euros:

| Step | `bank_p` | `alice` | `bob` | `lp_eur_payable` | available | reserved | utilized | repaying |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| facility open | 0 | 0 | 0 | 0 | 1,000,000 | 0 | 0 | 0 |
| deposits | 13,000 | 10,000 | 3,000 | 0 | 1,000,000 | 0 | 0 | 0 |
| order-1001 reserved | 13,000 | 5,000 | 3,000 | 0 | 995,000 | 5,000 | 0 | 0 |
| order-1001 filled | 13,000 | 5,000 | 3,000 | 5,000 | 995,000 | 0 | 5,000 | 0 |
| order-1002 filled 60% | 13,000 | 5,000 | 1,200 | 6,800 | 993,200 | 0 | 6,800 | 0 |
| order-1003 refused | 13,000 | 5,000 | 1,200 | 6,800 | 993,200 | 0 | 6,800 | 0 |
| order-1004 held | 13,000 | 3,000 | 1,200 | 6,800 | 991,200 | 2,000 | 6,800 | 0 |
| order-1004 expired | 13,000 | 5,000 | 1,200 | 6,800 | 993,200 | 0 | 6,800 | 0 |
| settle-2001 in flight | 9,000 | 5,000 | 1,200 | 2,800 and 4,000 held | 993,200 | 0 | 2,800 | 4,000 |
| order-1005 filled | 9,000 | 4,000 | 1,200 | 3,800 and 4,000 held | 992,200 | 0 | 3,800 | 4,000 |
| the wire landed | 9,000 | 4,000 | 1,200 | 3,800 | 992,200 | 0 | 3,800 | 4,000 |
| the facility restored | 9,000 | 4,000 | 1,200 | 3,800 | 996,200 | 0 | 3,800 | 0 |
| settle-2002 voided | 9,000 | 4,000 | 1,200 | 3,800 | 996,200 | 0 | 3,800 | 0 |

The coin side, in BTC:

| Step | `lp_btc_receivable` | `hot_wallet` | `cold_wallet` | `alice` | `bob` |
|---|---:|---:|---:|---:|---:|
| order-1001 filled | 0.05 | 0 | 0 | 0.05 | 0 |
| order-1002 filled 60% | 0.068 | 0 | 0 | 0.05 | 0.018 |
| order-1005 filled | 0.078 | 0 | 0 | 0.06 | 0.018 |
| two deliveries and a sweep | 0.008 | 0.005 | 0.065 | 0.06 | 0.018 |
| a top-up and a withdrawal | 0.008 | 0.015 | 0.015 | 0.02 | 0.018 |

The desk ends exactly backed. Euro assets of 9,000 against 4,000, 1,200 and 3,800
owed. Coin assets of 0.038 against 0.038 owed. The solvency report names the
accounts it sums, because the two capacity accounts hold euros that nobody is
owed, and counting them as assets would make the desk look a million euros rich.

## Concurrency

Two customers submit orders at the same time, and each one needs capacity. No
order reads the available balance, so there is no check to interleave with. The
reservation takes the capacity by consuming a posting of `credit_available`, and
the delete inside the commit transaction is the single-winner claim
([ADR-0012](../adr/0012-atomic-storage-commit.md)). One order gets the posting.
The other comes back as `LedgerError::DoubleSpend` and retries against what is
left.

So the facility is safe under any interleaving:

- an order that fits commits, and the change returns as new capacity;
- an order that does not fit is `LedgerError::Selection`, which is
  `InsufficientFunds`;
- an order that lost the race is `LedgerError::DoubleSpend`, and the caller
  retries.

The program runs three orders of 400,000 against a facility of 1,000,000 on a
desk of its own. Two fit, one does not, and the identity holds whatever the
order of execution was.

A retry is a new attempt and not a replay of the old one, which is the one wart
here. `authorize` creates the holding accounts before it commits, so a refused
authorize leaves its empty holds behind. The holding subaccount comes from a hash
of the submitted trade, so an identical retry collides with them and fails as
`InflightAlreadyOpen`. The program gives each attempt its own reference, and
sweeps the empty holds with `has_live_postings` and `close`.

## Invariants under test

`crates/kuatia/tests/credit_line.rs` holds one test per claim:

| Claim | Test |
|---|---|
| The credit identity holds at every step | `the_credit_identity_holds_through_every_phase` |
| Available credit never goes negative, and a refusal parks nothing | `an_order_past_the_limit_is_refused_and_parks_nothing` |
| An obligation cannot be settled twice | `a_reserved_obligation_cannot_be_settled_twice` |
| A hold cannot pay out more than it holds | `a_confirm_cannot_exceed_the_authorization` |
| A duplicate notification posts one time | `a_duplicate_notification_is_a_replay` |
| No interleaving overdraws the facility | `concurrent_reservations_cannot_overdraw_the_facility` |
| A void leaves no debt and no claim behind | `a_void_returns_the_euros_and_the_capacity_and_leaves_no_claim` |
| Delivery moves no euros and no capacity | `a_delivery_changes_neither_the_debt_nor_the_capacity` |
| The book stays backed, conserves, and the walk is clean | `the_desk_stays_backed_and_the_walk_stays_clean` |

## Coordination with the outside

The ledger is not the oracle. Whether the provider filled, whether the wire
landed, and whether the transaction confirmed all come from outside, and each
answer arrives late, twice, or never. The hold is what carries the unknown until
one of them answers, and it needs no workflow table:

- **Idempotent requests.** A transfer id is the hash of its content, so a
  repeated notification under the same reference is a replay and posts one time.
- **Crash recovery.** Every state is a committed balance. There is nothing to
  replay, so `list_open_inflights` is the recovery scan.
- **Timeouts.** A timeout is not a failure. The hold stays, and the order stays
  reserved until the provider answers or the deadline passes.
- **Out-of-order notifications.** A confirm per leg takes them in any order,
  because each leg settles on its own trigger.
- **Reconciliation.** `inflight_status` reports authorized, confirmed, voided and
  held per leg, which is what a provider statement is checked against.
- **Compensation.** A void is the compensation for anything still held. A
  confirmed entry compensates with `reverse`, which records the flow it moves
  ([ADR-0039](../adr/0039-a-reversal-records-its-flow.md)).

For legs that cannot be one entry, `workflow::run_transfers` commits a sequence
and reverses it LIFO on the first failure. This desk does not need it: every step
above is one transaction.

## Beside TigerBeetle

The brief this chapter answers was written for TigerBeetle. The mapping is close.

| TigerBeetle | Kuatia |
|---|---|
| Pending transfer, post, void | `authorize`, `confirm`, `void` over holding accounts |
| Linked transfers | One compound entry, atomic by construction |
| `debits_must_not_exceed_credits` | `AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT` |
| A ledger per currency | An asset, with conservation checked per asset |
| Idempotent transfer id | The content address |
| Cents and satoshis | `Amount` at the asset's `decimals` |
| Constant-time balance lookup | A cache point plus the folded tail ([ADR-0011](../adr/0011-cached-balance-projection.md)) |

[Beside TigerBeetle and Formance](../comparison.md) covers the differences that
do not show up here.

## Other models for the limit

1. **Capacity in a memo asset.** Register a third asset for the facility instead
   of using euros. The solvency report stops needing a list of accounts to skip,
   at the price of an asset that is not money. This is the better choice when
   several facilities exist.
2. **No capacity accounts.** Derive the available credit from the payable and the
   open orders. It needs the fewest accounts, and the limit is then enforced by a
   read before a write, which two concurrent orders defeat. The brief rules it
   out, and so does this ledger: a read never gates a write here.
3. **A book per counterparty.** A [`Book`](../glossary.md#book) gates which
   accounts and assets can take part in a transfer. It partitions no balance, so
   it buys nothing for a limit. It is still worth having to keep the deposit flow
   and the trading flow apart.
4. **A reservation account per order.** That is what a hold already is. Building
   it by hand gives up the leg table, the expiry sweep and the partial confirm.

## What the ledger does not enforce

- **The rate.** Each asset conserves on its own, so a transposed price commits
  cleanly. Nothing compares 5,000 EUR to 0.05 BTC.
- **The facts.** A fill, a wire and a confirmation are external truths. The
  ledger records the decision and never discovers it.
- **A cross-account sum.** Solvency, the credit parts and total liabilities are
  sums the application takes from per-account reads
  ([ADR-0020](../adr/0020-every-read-is-account-scoped.md)).
- **A limit as a number.** Both bounds sit at zero, so an arbitrary limit has to
  be pre-funded capacity. This is the one place the design works around the
  ledger instead of with it.

## The program

```rust
{{#include ../../crates/kuatia/examples/credit_line.rs}}
```
