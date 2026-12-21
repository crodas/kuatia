# A term loan

A lender that writes loans. It pays cash out, holds a claim instead, earns
interest on that claim day by day, takes the cash back in instalments, and now
and then does not.

[An exchange on a credit line](credit-line.md) is the other side of the same
relationship: it borrows a facility and settles it. This chapter lends, and it
adds the four entries that chapter never reaches:

- a disbursement, which converts cash into a claim and crosses no boundary;
- an accrual, which is the one entry that creates value on a schedule;
- an instalment, which retires several claims in one transaction;
- a loss, which is a claim that leaves the book instead of converting.

The program is `crates/kuatia/examples/loan.rs`. Run it with
`cargo run -p kuatia --example loan`. Its invariants are tests in
`crates/kuatia/tests/loan.rs`.

The rate is 7.3 percent on a 365-day year, so the daily accrual on 100,000 is
exactly 20.00 and every figure here is checkable by eye. The ledger computes
none of it.

## A loan is a base id, and a bucket is a subaccount

This is the one structural decision, and the obvious way round is the wrong one.
A loan is not a subaccount of a per-bucket account. It is a base id, and its
buckets are its subaccounts.

Two things force it:

- An inflight hold replaces the subaccount of its destination rather than
  nesting under it. A hold against `principal_receivable/loan-7` lands at
  `(principal_receivable, hash)`, so loans and holds would share one subaccount
  space.
- It inverts the cheap read. `balances` on a per-bucket account is one row per
  loan, which is the unbounded read [ADR-0020](../adr/0020-every-read-is-account-scoped.md)
  exists to prevent. `balances` on the loan is one row per bucket.

So one loan is one `balances` call, and `list_subaccounts` names the buckets it
still has open. A hold against the loan adds a row to that read, and the
`INFLIGHT` flag is what names it.

| Sub | Bucket | Flag | What it answers |
|---|---|---|---|
| 0 (main) | principal | `DEBIT_MUST_NOT_EXCEED_CREDIT` | What the borrower still owes |
| 1 | interest accrued | `DEBIT_MUST_NOT_EXCEED_CREDIT` | What the loan earned and has not collected |
| 2 | principal past due | `DEBIT_MUST_NOT_EXCEED_CREDIT` | Which part is late |
| 3 | allowance for loss | `CREDIT_MUST_NOT_EXCEED_DEBIT` | How much is not expected back |
| 4 | undrawn commitment | `DEBIT_MUST_NOT_EXCEED_CREDIT` | How much is still committed |

Each bucket is a full account record with its own flags, so a loan costs one
record per bucket it can ever use. The principal sits on the main account,
because every loan has one and a main account costs no extra record.

The rest of the book is shared.

| Group | Accounts | Flag |
|---|---|---|
| Custody | `cash` | `DEBIT_MUST_NOT_EXCEED_CREDIT` |
| Suspense | one subaccount per receipt | `CREDIT_MUST_NOT_EXCEED_DEBIT` |
| Boundaries | `funding`, `interest_income`, `provision_expense`, `loss`, `facility` | none |

```mermaid
graph LR
    funding(("funding"))
    income(("interest_income"))
    provision(("provision_expense"))
    loss(("loss"))
    facility(("facility"))

    cash["cash"]
    suspense["suspense/99"]

    subgraph "loan 7"
        principal["principal"]
        interest["interest"]
        pastdue["past due"]
        allowance["allowance"]
        undrawn["undrawn"]
    end

    funding -->|"capital"| cash
    facility -->|"the commitment"| undrawn
    cash -->|"the draw"| principal
    undrawn -->|"capacity spent"| facility
    income -->|"the accrual"| interest
    interest -->|"interest collected"| cash
    principal -->|"principal collected"| cash
    suspense -->|"a receipt lands"| cash
    principal -->|"the receipt applied"| suspense
    principal -->|"aged"| pastdue
    allowance -->|"the provision"| provision
    pastdue -->|"written off"| loss
    provision -->|"the provision released"| allowance
```

## Two flags carry every rule

Both balance bounds sit at zero and each one names a leg the account may not
create ([ADR-0034](../adr/0034-a-bound-is-a-rule-about-a-leg.md)). That is the
whole enforcement in this chapter, and no entry reads a balance to reach it.

| Flag | On | What becomes impossible |
|---|---|---|
| `DEBIT_MUST_NOT_EXCEED_CREDIT` | cash, and every claim bucket | Lending money the lender does not hold. Repaying more than a bucket owes. Drawing past the commitment |
| `CREDIT_MUST_NOT_EXCEED_DEBIT` | the suspense, the allowance | Applying more than a receipt brought. Releasing more provision than was raised |

The ceiling is the mirror of the floor, and this chapter is where it earns its
place. A ceiling account creates no credit leg, so it pays by minting the debit
it is allowed to create, and it absorbs a credit only by consuming a debit leg
it issued. A suspense account and an allowance are exactly that shape.

No boundary takes a normal-side flag. A boundary mints debit legs, so its
balance is a debit, and `balance_in_normal_side` reports an unflagged account as
the credit a report wants ([ADR-0025](../adr/0025-an-account-declares-its-normal-side.md)).
The rule, once: set `CREDIT_NORMAL` where the account holds credit legs and the
oriented read must agree with `balance`, and leave it off wherever the account
mints debits.

## The entry shapes

### A commitment is capacity, and a draw spends it

There is no numeric limit field in this ledger, so a commitment of 120,000 is
120,000 EUR of capacity, credited one time from the `facility` boundary into an
account that forbids overdraft. The credit-line chapter settles that argument;
nothing here repeats it.

```text
facility -> loan_7/undrawn   120,000.00 EUR   "loan-7-commitment"
```

A draw is two movements in one entry:

```text
cash           -> loan_7           100,000.00 EUR
loan_7/undrawn -> facility         100,000.00 EUR
```

The first converts cash into a claim. Both accounts hold credit legs and both
sit in the custody tree, so the movement crosses no boundary: the lender's
assets changed form and did not change size. The floor on `cash` is what
refuses a loan the lender cannot fund. The second spends the capacity, so a
draw past the commitment is refused by the floor on `loan_7/undrawn` and the
whole entry is refused with it.

There is no drawn twin of that account. For a term loan it would only ever
count cumulative disbursement, which `turnover` already reports. The pair earns
its place where a multi-draw commitment must be enforced, because a read cannot
enforce it and a floor can. Loan 8 in the program has no commitment and
therefore no such account.

### An accrual creates value on a schedule

```text
interest_income -> loan_7/interest   20.00 EUR   value date: 2026-01-07
```

This is the only entry in any chapter whose source is an unbounded account and
whose schedule is a calendar. The income boundary mints the debit leg, the
bucket takes the credit, and the entry commits as zero against zero.

The value date is a business fact and it is inside the content address
([ADR-0016](../adr/0016-value-date-separate-from-commit-time.md)). So two
identical accruals on two days are two transfers, and neither needs a reference
to tell it from the other. A period figure then comes from `query_transfers`
over `from_value_date` and `to_value_date`. It does not come from
`balance_as_of`, which is a commit instant and never a value date, and which
would put a late-posted accrual in the period it was typed rather than the
period it belongs to.

### An instalment retires claims, and a wrong one retires none

```text
loan_7/interest -> cash      600.00 EUR
loan_7          -> cash    9,400.00 EUR
```

Interest first, then principal. That order is wholly the application's: a floor
refuses an overpayment and enforces no sequence, and `kuatia_core::allocate`
divides one amount by weight rather than filling a waterfall
([ADR-0033](../adr/0033-an-exact-split-by-weight.md)).

One cent more interest than accrued refuses the entire entry as
`LedgerError::Selection`, and no principal moves and no cash lands, because the
entry is one transaction. The refusal names no bucket. An application that
needs to know which movement was short has to compute the allocation from the
reads it already has, because a read never gates a write here.

### A receipt that arrives before anyone can allocate it

The money is real the moment it lands, so cash must rise then. What it settles
is not known yet, which is the whole problem. The ceiling answers it in two
entries:

```text
suspense/99     -> cash        10,500.00 EUR   "receipt-99-arrived"

loan_7/interest -> suspense/99    543.60 EUR   "receipt-99-applied"
loan_7          -> suspense/99  9,456.40 EUR
```

On arrival the suspense mints the debit leg it is allowed to create, and that
debit is the record of what came in. On application its drafted credit legs are
dropped and the entry is covered by consuming that debit, so cash is not touched
a second time. Three figures fall out and none of them needs a second account:

- `balance(suspense/99)` is the amount still unapplied;
- an application larger than the arrival is `InsufficientFunds`;
- an overpayment is the remainder left sitting there, so this chapter needs no
  overpayment account of its own.

The remainder settles against a later claim, and that drains the subaccount. A
drained subaccount holds no live posting, so `close` succeeds and the receipt is
finished rather than marked as finished. This is the
[suspense account](../pending-states.md) of the pending-state table, and the
ceiling is what makes it reconcile itself.

### Delinquency is a bucket move

```text
loan_7 -> loan_7/past_due   5,000.00 EUR
```

Both accounts are floored and both hold credit legs, so nothing enters or leaves
the book and the total the borrower owes does not move. A caution comes with it:
the debit side of a turnover says that value left a bucket and never says why,
so this reclassification reads there exactly as a collection would
([ADR-0026](../adr/0026-the-turnover-of-an-account.md)). A figure that must
separate the two reads the transfer log by reference.

### A provision, and the write-off that spends it

```text
loan_8/allowance -> provision_expense   5,000.00 EUR   "loan-8-provision-1"

loan_8/past_due  -> loss                5,000.00 EUR   "loan-8-write-off-1"
provision_expense -> loan_8/allowance   5,000.00 EUR
```

The allowance raises a provision by minting its debit, and it then holds a debit
against a book whose claims are credits. That is what a contra account is here.
The carrying value is the claim buckets netted against it, which is two
account-scoped reads and one `checked_net`, the one operation that crosses the
two sides.

The write-off takes the claim out of the book and releases the provision in the
same entry, because the hit was already taken when the provision was raised. The
release consumes the allowance's own debit leg, so releasing more than was ever
provisioned is structurally impossible rather than an application rule. The
carrying value does not move across a provisioned write-off, which is the point
of having raised it.

A write-off is a new entry and never a `reverse`, for two reasons:

- a reversal keeps the value date of the original, so reversing an accrual would
  undo income in the period that earned it;
- `reverse` consumes the postings the original created, and an instalment or a
  compaction may already have spent them. Then the reversal fails as
  `DoubleSpend`, and no amount of intent recovers it.

## How the books evolve

Loan 7, in euros. The cash column is the whole book's.

| Step | principal | interest | undrawn | suspense | cash |
|---|---:|---:|---:|---:|---:|
| capital in | 0 | 0 | 0 | 0 | 500,000 |
| commitment open | 0 | 0 | 120,000 | 0 | 500,000 |
| draw 1 | 100,000 | 0 | 20,000 | 0 | 400,000 |
| a month of accrual | 100,000 | 600 | 20,000 | 0 | 400,000 |
| instalment 1 | 90,600 | 0 | 20,000 | 0 | 410,000 |
| a mis-allocated instalment | 90,600 | 0 | 20,000 | 0 | 410,000 |
| receipt 99 arrives | 90,600 | 0 | 20,000 | 10,500 | 420,500 |
| month 2 accrued | 90,600 | 543.60 | 20,000 | 10,500 | 420,500 |
| receipt 99 applied | 81,143.60 | 0 | 20,000 | 500 | 420,500 |
| the remainder settled, receipt closed | 80,643.60 | 0 | 20,000 | 0 | 420,500 |
| draw 2 | 100,643.60 | 0 | 0 | 0 | 400,500 |
| draw 3 refused | 100,643.60 | 0 | 0 | 0 | 400,500 |

Loan 8, which has no commitment:

| Step | principal | interest | past due | allowance | carrying |
|---|---:|---:|---:|---:|---:|
| draw | 50,000 | 0 | 0 | 0 | 50,000 |
| a month accrued | 50,000 | 300 | 0 | 0 | 50,300 |
| one instalment late | 45,000 | 300 | 5,000 | 5,000 Dr | 45,300 |
| written off | 45,000 | 300 | 0 | 0 | 45,300 |

The book closes with 350,500 of cash against 100,643.60 and 45,300 of claims.
That is 496,443.60, against 500,000 of capital and 1,443.60 of interest less
5,000 of realized loss. The program asserts the two sides agree, and it also
adds every account in the book at every step and asserts the total is nothing.

## Concurrency, and the one thing a content address does not buy

Two disbursements at the same time both select the largest posting of `cash`.
One wins on the claiming delete inside the commit transaction, and the other
comes back as `LedgerError::DoubleSpend`
([ADR-0012](../adr/0012-atomic-storage-commit.md)). That part is the credit-line
story unchanged.

What is new is what a retry costs. A content address covers the *resolved
envelope*, so a replay of one identical envelope posts one time, and a retry of
the same intent that selects other postings hashes differently and posts again.
For a payment that is a nuisance. For a disbursement it is money out of the door
twice.

So the dedup key for a disbursement is an inflight hold, not the reference. A
hold keys on the hash of the submitted transfer, and a second authorize of the
identical request comes back as `InflightAlreadyOpen`. The hold is then
confirmed when the wire lands and voided when it does not, which is the
three-trigger settlement of the credit-line chapter.

## Invariants under test

`crates/kuatia/tests/loan.rs` holds one test per claim:

| Claim | Test |
|---|---|
| The whole book adds to nothing at every phase | `the_book_stays_balanced_through_every_phase` |
| The lender cannot lend money it does not hold | `a_disbursement_the_lender_cannot_fund_is_refused` |
| A draw past the commitment is refused | `a_draw_past_the_commitment_is_refused` |
| A mis-allocated instalment lands no cash | `an_instalment_past_what_is_owed_posts_no_cash` |
| A receipt cannot pay out more than arrived | `an_application_past_the_receipt_is_refused` |
| An overpayment is the remainder in the suspense | `an_overpayment_is_the_remainder_in_the_suspense` |
| A provision cannot be released twice | `a_release_past_the_provision_is_refused` |
| A duplicate disbursement is caught by the hold | `a_duplicate_disbursement_is_already_inflight` |
| Aging changes the bucket and not the total | `aging_changes_the_bucket_and_not_the_total` |
| One loan reads nothing of another | `one_loan_statement_ignores_the_other` |
| A compaction forfeits the reversal | `a_compaction_forfeits_the_reversal` |
| The lender stays backed and the walk stays clean | `the_lender_stays_backed_and_the_walk_stays_clean` |

## What a daily accrual costs

An accrual mints one debit leg on the income boundary, and nothing ever consumes
it. One loan that accrues daily for a year leaves 365 of them, and a book of
loans multiplies that. The buckets do not have this problem: the next instalment
spends their legs, so a bucket's live set is bounded by the accrual-to-
collection cycle.

So compaction belongs on the income boundary and not on a bucket
([ADR-0021](../adr/0021-compaction-of-an-accounts-live-postings.md)). Resolve
does not pay for the growth, because a selection read answers only the side it
may consume, but `balance`, the live-posting count and the audit walk all do.
The price of folding is named above: a folded accrual can no longer be reversed.

## Other models

1. **A per-loan mirror on a counterparty boundary.** Give each loan a boundary
   subaccount, and its mirror is every euro disbursed less every euro repaid, so
   one read covers every bucket at once. `balances` on the loan answers the same
   question in one read, and the mirror doubles the movements of every entry.
2. **A loan as a subaccount of a per-bucket account.** The way round this
   chapter rejects, for the two reasons above.
3. **An asset per loan.** Conservation then isolates each loan from every other,
   at the price of an asset registry that grows with the book.
4. **The schedule as pre-funded capacity**, one posting per instalment. It makes
   an early settlement a reversal of entries that have not happened yet.
5. **Interest folded into the principal bucket.** The bucket then cannot say
   what was accrued, and the turnover cannot separate it.
6. **An origination fee.** It is the accrual shape with a bucket of its own.

## What the ledger does not enforce

- **The rate, the day count and the schedule.** The application computes every
  figure and the ledger records the decision.
- **The order of a waterfall.** A floor refuses an overpayment per bucket and
  enforces no sequence between them.
- **The allowance against the claim.** Both bounds sit at zero, so a provision
  larger than the loan stays expressible. Only the release is bounded, and it is
  bounded by what was raised.
- **A portfolio total.** One loan is one `balances` call. A figure across loans
  belongs to the application or to a read model off the event stream
  ([ADR-0005](../adr/0005-event-stream-vs-transfer-log.md)).
- **Why value left a bucket.** A turnover is a gross flow pair, and a
  collection, a reclassification and a write-off read the same on its debit
  side.

## The program

```rust
{{#include ../../crates/kuatia/examples/loan.rs}}
```
