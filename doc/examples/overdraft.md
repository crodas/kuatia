# The balance bounds

Two accounts hold the same 30.00 USD. Both try to pay 70.00 USD. One succeeds
and goes negative. The ledger refuses the other. The difference is one flag.

An account from `Account::new` is unbounded. It proves nothing when it is
debited, so resolve creates one debit leg for the whole debit and consumes none
of the postings it holds. The transfer still records, because value conserves
per asset: nothing is consumed, and the created pair sums to zero.

An account from `Account::debit_must_not_exceed_credit` carries
`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`. It cannot take a debit leg, so it
must cover the debit from its own credit postings, and selection fails with
`InsufficientFunds` when they do not.

An account from `Account::credit_must_not_exceed_debit` carries the mirror flag,
`AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT`. Its balance must not go positive,
so it refuses the credit that would leave it holding value.

An account from `Account::balance_must_net_to_zero` carries the third bound,
`AccountFlags::BALANCE_MUST_NET_TO_ZERO`, and its balance must be exactly zero.
The [clearing account example](runnable.md#a-clearing-account) shows it.

See [accounts](../accounts.md#balance-constraint) for the rule, and
[transfers](../transfers.md#resolve-algorithm) for the point in resolve where it
applies.

The program below prints all three outcomes:

```text
Both accounts hold 30.00 USD. Both now try to pay 70.00 USD.

treasury permits overdraft (Account::new):
    credit    30.00 USD  Live
  commit succeeded, balance -40.00 USD
  it proved nothing, so the 30.00 credit stands and a 70.00 debit was minted:
    credit    30.00 USD  Live
    debit     70.00 USD  Live

wallet forbids overdraft (Account::debit_must_not_exceed_credit):
    credit    30.00 USD  Live
  commit refused: available 30.00 USD, requested 70.00 USD
  balance unchanged at 30.00 USD

vault forbids a surplus (Account::credit_must_not_exceed_debit):
  commit refused: that is a surplus of 1000 minor units
  balance unchanged at 0.00 USD
```

The minted debit leg is the reason the balance reads -40.00, and no field
changed. The treasury holds two live postings, a credit of 30.00 and a debit of
70.00, and the balance is the sum of their signed forms. The merchant's credit
of 70.00 makes the transfer conserve: nothing consumed, and 70.00 against -70.00
created.

The side is what tells the two treasury postings apart. An amount is a
magnitude, so both print as a plain figure, and only the side says which way
each one goes.

The treasury keeps both postings. Selection never visits an account that permits
overdraft, so nothing consumes either one, and the live set of such an account
only grows. [Compaction](../architecture.md#compaction) folds the pile back into
one posting of its net sum.

```rust
{{#include ../../crates/kuatia/examples/overdraft.rs}}
```
