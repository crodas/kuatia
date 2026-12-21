# A credit card

A bank that issues cards. It pays a merchant, holds a claim on the cardholder,
charges interest on whatever revolves, bills a minimum each cycle, and takes
the money back over and over against the same limit.

[A term loan](loan.md) lends a fixed sum one time. This chapter lends again and
again, so it adds three shapes that chapter never reaches:

- a limit that refuses a purchase past it, and no account holds a limit field
  for it to read;
- a minimum payment, billed into buckets of its own, so a short payment leaves
  an exact record of what is still due;
- interest on a revolving balance, which a statement paid in full leaves at
  nothing.

A chargeback closes the set. It is the one operation in the book that
`Ledger::reverse` fits.

The program is `crates/kuatia/examples/credit_card.rs`. Run it with
`cargo run -p kuatia --example credit_card`. Its invariants are tests in
`crates/kuatia/tests/credit_card.rs`. Every card operation is a method that
`main` calls, so the entry shape of a purchase, a statement and a payment each
sit in one place.

The rate is 0.1 percent a day, which is 36.5 percent on a 365-day year, so a
day on 1,900.00 is exactly 1.90 and every figure here is checkable by eye. The
ledger computes none of it.

## A limit is capacity, and a purchase spends it

There is no limit field. The limit is capacity, credited one time from a
boundary into a bucket that forbids overdraft:

```rust
ledger.transfer(LIMIT, (card, AVAILABLE), ("5000.00", &usd), "card-8-limit").await?;
```

A purchase then takes the capacity in the same transaction that creates the
claim:

```rust
TransferBuilder::new()
    .transfer(CASH, (card, BALANCE), (amount, usd))
    .transfer((card, AVAILABLE), LIMIT, (amount, usd))
```

The second movement is the whole of the rule. `DEBIT_MUST_NOT_EXCEED_CREDIT`
forbids a created debit leg on the available bucket
([ADR-0034](../adr/0034-a-bound-is-a-rule-about-a-leg.md)), so the bucket can
only be drawn down by what it holds, and a purchase past it fails with
`LedgerError::Selection`. Nothing reads a balance to decide, and nothing
compares a number against a column. Two purchases at the same instant contend
for the same postings, so one wins the claiming delete inside the commit
transaction ([ADR-0012](../adr/0012-atomic-storage-commit.md)) and no
interleaving takes a card past its limit.

The capacity model is the credit-line pattern of the
[credit line](credit-line.md) chapter, applied to a cardholder instead of a
provider.

## The buckets

A card is a base id and its buckets are its subaccounts. [The loan
chapter](loan.md#a-loan-is-a-base-id-and-a-bucket-is-a-subaccount) argues that
way round, and this program takes it as settled: `balances` on the card answers
one row per bucket, and a hold against the card adds a row to the same read.

| Sub | Bucket | What it answers |
|---|---|---|
| 0 (main) | revolving balance | Purchases no statement has billed |
| 1 | interest accrued | Interest no statement has billed |
| 2 | principal due | The principal slice this statement billed |
| 3 | interest due | The interest this statement billed |
| 4 | available credit | Open to buy |

Every bucket carries `DEBIT_MUST_NOT_EXCEED_CREDIT` and nothing else. On the
available bucket the flag is the limit. On each claim bucket it refuses an
application larger than the bucket owes, which is why a payment needs no
ceiling written in Rust.

The rest of the book is three boundaries and the cash the bank holds.

| Group | Accounts | Flag |
|---|---|---|
| Boundaries | `funding`, `interest_income`, `limit` | none |
| Custody | `cash` | `DEBIT_MUST_NOT_EXCEED_CREDIT` |

A boundary mints debit legs, so its balance is the mirror of what the book
holds. None takes a normal-side flag, because `balance_in_normal_side` already
reports an unflagged account as the credit a report wants
([ADR-0025](../adr/0025-an-account-declares-its-normal-side.md)).

## Why the two due buckets stay apart

One due bucket would be enough to bill a minimum. It would also hide the
principal inside a figure that mixes interest into it, and then nothing could
say what the limit still covers. With the parts apart, one identity answers
that at every instant:

```text
available + revolving balance + principal due == limit
```

That identity is the whole of "no over the limit". `check_capacity` asserts it
after each step of the program, and a break means an entry forgot its capacity
movement. No balance read enforces the limit instead.

## The entry shapes

### A chargeback is the one reversal in the book

The cardholder says a purchase was never theirs. `reverse` mirrors both
movements of the original, so the claim falls and the capacity comes back in
one call and under no second rule.

```rust
ledger.reverse(&disputed.transfer_id).await?;
```

The [loan chapter](loan.md#a-provision-and-the-write-off-that-spends-it)
refuses `reverse` for a write-off, and the two cases differ in exactly two
ways. A reversal consumes the postings the original created, so it works only
while all of them are still live, and a chargeback lands before a statement or
a payment can spend them. A reversal also keeps the value date of the original,
which is what a disputed charge wants and what a loss in a later period does
not.

### An accrual charges what revolved

```rust
TransferBuilder::new()
    .transfer(INTEREST_INCOME, (card, INTEREST), day)
    .value_date(date)
```

The base is the revolving balance alone, so interest does not compound inside a
cycle. The value date is inside the content address, so two identical accruals
on two days are two transfers and neither needs a reference to tell it from the
other ([ADR-0016](../adr/0016-value-date-separate-from-commit-time.md)).

A rate is a split, so `allocate` computes it and owns the remainder rule
([ADR-0033](../adr/0033-an-exact-split-by-weight.md)).
`allocate(&balance, &[1, 999])` is 0.1 percent and 99.9 percent, and the first
part is the charge.

### A statement bills the minimum into buckets of its own

```rust
TransferBuilder::new()
    .transfer((card, BALANCE), (card, PRINCIPAL_DUE), principal)
    .transfer((card, INTEREST), (card, INTEREST_DUE), interest)
```

Nothing enters or leaves the book, and the total the cardholder owes does not
move. What changes is that part of it now has a due date. The minimum is 5
percent of the revolving balance, a floor of 25.00 under that, and every cent
of interest the cycle accrued. `allocate(&balance, &[1, 19])` is the 5 percent.

### A payment runs the waterfall in one entry

The order is interest due, principal due, interest accrued, then the revolving
balance. Each part credits cash, and one more movement returns capacity:

```rust
builder = builder.transfer(LIMIT, (card, AVAILABLE), principal);
```

Capacity comes back for the part that retired principal and not for the part
that paid interest, because interest never spent any. That one line is the
difference between a card and a loan.

A payment larger than the whole debt needs no check. `pay` leaves the remainder
at the revolving balance, and the floor on that bucket refuses the entry.

## Interest spends no capacity, and what that costs

Only a purchase spends capacity. An accrual raises what the cardholder owes and
touches the limit at nothing, so the bank never refuses its own income.

The price is that what is owed and what the card can still buy no longer add to
the limit. After a month of interest, card 8 owes 1,953.20 and can still buy
3,100.00, and the sum passes the 5,000.00 limit by the 53.20 that accrued. Both
figures are right. The limit bounds a purchase, and it was never a bound on the
debt.

An issuer that wants the limit to bound the whole exposure pairs a capacity
movement with the accrual as well. The identity then covers every bucket, and
the cost is that an accrual at the limit is refused, which is a refusal of the
bank's own income.

## The grace period needs no date rule

A card that owes nothing is charged nothing. The accrual reads a zero revolving
balance, returns `None` and commits no transfer at all, because a zero movement
is not a movement. Card 7 pays its statement in full and the next accrual posts
nothing, and no date rule took part in that.

A real grace period is a date rule, and it belongs in the application. What the
ledger gives is the base the rule multiplies.

## How the books evolve

Card 7 pays in full. Card 8 revolves.

| Step | Card 7 revolving | Card 7 available | Card 8 revolving | Card 8 interest | Card 8 available |
|---|---|---|---|---|---|
| Issued | 0.00 | 3000.00 | 0.00 | 0.00 | 5000.00 |
| Purchases | 550.00 | 2450.00 | 2000.00 | 0.00 | 3000.00 |
| Chargeback of 150.00 | 400.00 | 2600.00 | | | |
| Statement, minimum paid | 0.00 | 3000.00 | 1900.00 | 0.00 | 3100.00 |
| 28 days at 1.90 | | | 1900.00 | 53.20 | 3100.00 |
| 3200.00 refused | | | 1900.00 | 53.20 | 3100.00 |
| 3100.00 posted | | | 5000.00 | 53.20 | 0.00 |
| Statement of 303.20 | | | 4750.00 | 0.00 | 0.00 |
| 100.00 paid, 203.20 due | | | 4750.00 | 0.00 | 46.80 |
| 203.20 paid | | | 4750.00 | 0.00 | 250.00 |

The closing report adds the two sides from account-scoped reads. The bank holds
15,303.20 of cash and a claim of 4,750.00 on card 8, which is 20,053.20. The
capital of 20,000.00 and the interest income of 53.20 are the same figure. The
program asserts the two as amounts, so one comparison covers the asset, the
magnitude and the side.

## Invariants under test

`crates/kuatia/tests/credit_card.rs` holds one test per claim:

| Claim | Test |
|---|---|
| A purchase past the limit is refused and pays no merchant | `a_purchase_past_the_available_credit_is_refused` |
| The limit is exact to the cent | `a_purchase_for_the_last_cent_of_the_limit_is_accepted` |
| The capacity identity survives every operation | `the_capacity_identity_survives_every_operation` |
| Interest spends no capacity | `interest_spends_no_capacity` |
| A payment returns capacity for its principal part only | `a_payment_restores_capacity_for_its_principal_part_only` |
| A payment past the whole debt is refused | `a_payment_past_the_whole_debt_is_refused` |
| The minimum is the percentage, or the floor under it | `the_minimum_is_the_percentage_or_the_floor` |
| The minimum carries every cent of billed interest | `the_minimum_carries_every_cent_of_billed_interest` |
| A short payment is accepted, and the due buckets hold the shortfall | `a_short_payment_is_accepted_and_the_due_buckets_hold_the_shortfall` |
| A card that owes nothing is charged nothing | `an_accrual_on_a_card_that_owes_nothing_posts_nothing` |
| A chargeback returns the capacity with no second entry | `a_chargeback_hands_the_capacity_back` |
| The bank stays backed and the walk stays clean | `the_book_conserves_and_the_audit_walk_is_clean` |

## What a daily accrual costs

An accrual mints one debit leg on the income boundary, and nothing ever
consumes it. The program folds that pile with `compact`, which is what
[ADR-0021](../adr/0021-compaction-of-an-accounts-live-postings.md) exists for.
The buckets need no fold: the next payment spends their legs. The price of a
fold is named in the [loan chapter](loan.md#what-a-daily-accrual-costs), and it
is that a folded accrual can no longer be reversed.

## Other models

1. **An authorization hold per purchase.** A card authorization is the inflight
   shape, and [inflight holds](../inflight.md) covers it. The hold parks the
   capacity, and a capture or a void then follows. This chapter settles each
   purchase at once so the limit is the only subject.
2. **A late fee.** It is the accrual shape with a bucket of its own, charged
   while a due bucket still holds a balance at the next cycle.
3. **An over-limit allowance.** Credit a second capacity bucket and let a
   purchase draw on it after the first is empty. The limit then has two tiers
   and no code changed.
4. **Interest folded into the revolving balance.** The bucket then cannot say
   what was charged, the turnover cannot separate it, and the next accrual
   compounds inside the cycle.
5. **One due bucket.** The way round this chapter rejects, for the reason
   above.
6. **A limit increase.** A second credit into the available bucket, which is
   the issuance entry again.

## What the ledger does not enforce

- **The rate, the day count and the minimum.** The application computes every
  figure and the ledger records the decision.
- **The order of a waterfall.** A floor refuses an over-application per bucket
  and enforces no sequence between them.
- **The minimum itself.** A short payment is accepted, and what the ledger
  gives instead is the exact record of the shortfall in the due buckets.
- **The grace period.** A paid card is charged nothing, and a date rule is the
  application's.
- **A portfolio total.** One card is one `balances` call. A figure across cards
  belongs to the application or to a read model off the event stream
  ([ADR-0005](../adr/0005-event-stream-vs-transfer-log.md)).

## The program

```rust
{{#include ../../crates/kuatia/examples/credit_card.rs}}
```
