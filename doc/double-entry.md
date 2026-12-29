# How double entry works

Most ledgers keep a balance and change it. Kuatia keeps no balance at all, and
still gives you double entry. The mechanism is not the one an accountant expects,
and the guarantee is the one an accountant wants.

This page explains the rule, then models a whole exchange with it: every inbound
flow, every internal move, and every outbound flow. The runnable form is
`crates/kuatia/examples/exchange.rs`, and the
[exchange chapter](examples/exchange.md) walks the code.

## The one rule

A transfer creates some postings, and it consumes some others or none at all.
The next section says which. It is accepted only if this holds, per asset:

```
sum(consumed) == sum(created)
```

A [posting](glossary.md#posting) is a quantity of one asset on one side of the
book, owned by exactly one account. Its amount carries a
[`Direction`](glossary.md#direction), which is `Debit` or `Credit`, beside a
magnitude that is never negative. Both are fields, so the direction is a fact
about the quantity and never the sign of a number (ADR-0035). A credit of 500
and a debit of 500 both hold 500, and `into_debit` is what points one the other
way. The columns are the same shape: a magnitude, and a direction column that
names the side.

The rule holds two constraints, and a reader often meets them as two separate
rules:

- An entry destroys no value and creates none. What it consumes, it creates
  again, in the same asset.
- An entry that consumes nothing creates legs that cancel. So a created credit
  needs a counterpart debit, and that pair is how value enters the ledger. The
  sum above states it already, because a debit and a credit are opposite and
  both sides come to zero.
- A debit and a credit net to zero. Add the balances of the accounts one entry
  touches and the total is zero in each asset. [Why that is double
  entry](#why-that-is-double-entry) takes the same identity over the whole live
  set, where it is the trial balance.
- A posting never moves between accounts. An entry consumes the postings of the
  payer and creates new postings for the payee, so value moves because one row
  leaves the live set and other rows enter it. No entry updates the owner of a
  posting, or its amount. A consumed posting leaves the live set and the
  immutable record keeps it forever, which is what "spent" means here.

A balance is the sum of the live postings of one account in one asset. No balance
field exists, so none can drift, and the write path contains no `UPDATE` of a
value. An account's balance is a question you ask.

## Two ways value moves

A bound names the leg an account may not create, and selection is how the
account settles a net it cannot create that leg for.

| The account | Covers a net debit by | Covers a net credit by |
|---|---|---|
| forbids overdraft | consuming its credit legs largest-first, or failing | taking a credit leg |
| forbids a surplus | taking a debit leg | consuming its debit legs largest-first, or failing |
| neither | consuming its credit legs, then minting the rest | taking a credit leg |

The first path is the UTXO mechanism. The account must prove it holds what it
owes, so it pays from its own credit postings, and the remainder comes back as
change.

The third path is how value enters and leaves the building. An account with no
bound may create the debit leg itself, so resolve spends what the account holds
and mints only the remainder. The code and the records call that remainder a
mint, or the offset
([ADR-0034](adr/0034-a-bound-is-a-rule-about-a-leg.md)).

Per-asset conservation holds either way. A created pair satisfies it as zero
against zero, because it consumes nothing and the two new legs cancel. That is
the `A minted offset` row of the table below, and it is the whole reason the
per-entry check is not a trial balance.

## Why that is double entry

Classical bookkeeping states `Σ debits = Σ credits`. Kuatia states
`sum(consumed) == sum(created)` per asset. The relationship between the two is
the thing most readers get wrong first, so here it is directly.

Take the whole ledger rather than one entry. Every transfer conserves value per
asset and the ledger starts empty, so the sum of every live posting is zero, per
asset, forever:

```
Sum(live debits) == Sum(live credits)     per asset
```

That is the trial-balance identity. The fact was always true. What a typed side
changed, and what the directed amount of
[ADR-0035](adr/0035-an-amount-carries-its-direction.md) keeps, is that you can
read it without a translation table.

## What the per-entry check is not

The per-entry check is **not** a trial balance. `sum(consumed)` and
`sum(created)` are the two sides of an *envelope*, and those are not the debit
and the credit side of an entry. Three things get in the way:

| Posting event | Why it is not an accounting leg |
|---|---|
| A consumed posting | It stood on the credit side when it was created. Spending it takes value out, and no debit posting was written: a row left the live index |
| A change posting | A credit leg with no business counterpart. Selection overshot and the remainder came back |
| A minted offset | A debit leg with no consumption. An account with no floor creates one for its whole net debit |

Follow the third one through. A deposit of 500 consumes nothing and creates a
debit of 500 beside a credit of 500. Both sides of the check come to zero. The
entry is correct, and the check that proves it correct names no magnitude.

So the per-entry check proves one thing: the entry created no value out of
nothing. The trial balance is the global identity over the live set. The gross
figures are computed separately, from the per-account delta, by
`kuatia_core::totals`, and they report that deposit as 500 against 500.
`ConservationViolation` carries them, so a rejection names the figure it checked.

## Model an exchange in two trees

A conservation ledger has one value dimension. An exchange has two questions
about the same coin:

- **Where does the value sit?** In the bank, with a liquidity provider, in the
  hot wallet, in cold storage.
- **Who is owed it?** A client balance is a claim on the exchange, and it moves
  when clients trade although no coin does.

A classical balance sheet answers both because it has an asset side and a
liability side. An account here carries no accounting class, on purpose (see
[accounts](accounts.md#accounts-carry-no-accounting-class)). The duality comes
back as structure instead: two trees of accounts, each funded from its own
boundary.

| Tree | Accounts | Flags | Answers |
|---|---|---|---|
| Custody | `fiat_vault`, `lp_fiat`, `hot_wallet`, `cold_wallet`, `pending_deposits` | `DEBIT_MUST_NOT_EXCEED_CREDIT` | Where the value is |
| Claims | `alice`, `bob` | `DEBIT_MUST_NOT_EXCEED_CREDIT` | What the exchange owes |
| Boundaries | `bank`, `chain`, `claims` | none | Where value crosses in and out |
| Income | `fees` | none | What the desk earned |

A [boundary account](glossary.md#account) is one that mints its own debit legs.
Its balance is the mirror of what the ledger holds on that side. A bank boundary
at `104,500.00 USD Dr` is not a debt. It is the only record that 104,500.00 came
in from outside. Flip it with `Amount::reversed` and a report states
`104,500.00 USD Cr`.

## Every flow

Each row is one entry. The tree column is what makes a flow safe to review. A
reviewer who knows the shape knows which accounts an entry has any business
with.

The `Runs` column says whether the example program executes the flow or this
page only describes it.

| Flow | Movements | Touches | Runs |
|---|---|---|---|
| Working capital in | `bank -> fiat_vault` | Custody | yes |
| Client fiat deposit | `bank -> fiat_vault`, `claims -> alice` | Both | yes |
| Client coin deposit, unconfirmed | `chain -> pending_deposits` | Custody | yes |
| Confirmation | `pending_deposits -> hot_wallet`, `claims -> bob` | Both | yes |
| Reorg of an unconfirmed deposit | `pending_deposits -> chain` | Custody | no |
| Fiat to the liquidity provider | `fiat_vault -> lp_fiat` | Custody | yes |
| Sweep to cold storage | `hot_wallet -> cold_wallet` | Custody | yes |
| Top up the hot wallet | `cold_wallet -> hot_wallet` | Custody | yes |
| Trade, matched | `alice -> bob` (USD), `bob -> alice` (BTC) | Claims | yes |
| Trade, quoted by the desk | `alice -> market` (USD), `market -> alice` (BTC) | Claims and the desk | yes, in `fx_desk` |
| Trading fee | `alice -> fees` | Claims | yes |
| Client fiat withdrawal | `alice -> claims`, `fiat_vault -> bank` | Both | yes |
| Client coin withdrawal | `bob -> claims`, `hot_wallet -> chain` | Both | yes |
| Withdrawal fee | `bob -> fees` | Claims | no |
| Reversed deposit | `reverse(transfer_id)` | Both | no |
| Compaction | `compact(account, asset)` | One account | no, see `compaction` |

Three rules fall out of that table, and they are the whole model:

1. **Value entering or leaving the building crosses both trees.**
2. **A custody move touches no claim.** Nobody's balance changed.
3. **A trade touches no coin.** The exchange holds it either way, whether the
   desk matched two clients or quoted the rate itself.

## A deposit needs two movements

When a client wires $5,000, two things become true at once. The cash is in the
exchange's bank account, and the exchange owes the client $5,000. Both are
credits, so both need a debit facing them, and each debit comes from its own
boundary.

```rust
let alice_in = TransferBuilder::new()
    .transfer(BANK, FIAT_VAULT, ("5000.00", &usd))
    .transfer(CLAIMS, ALICE, ("5000.00", &usd))
    .reference("alice-deposit")
    .build()?;
ledger.commit(alice_in).await?;
```

Half of that entry is a lie in either direction. Record only the cash and the
exchange has money it owes nobody. Record only the claim and it owes money it
never received. One transfer cannot say both, and a compound one can. The legs
commit together or not at all, which is what a journal entry has always meant.

A coin deposit has the same shape, in two steps, because coin arrives before it
is final. The next section covers that.

## An unconfirmed deposit is an account, not a flag

Coin that has arrived on-chain and is not yet credited sits in a
`pending_deposits` custody account. The claim is not issued yet, so the claims
tree stays out of the first entry:

```rust
// Seen on-chain, not yet confirmed. No claim exists yet.
ledger.transfer(CHAIN, PENDING_DEPOSITS, ("0.1", &btc), "seen-0.1").await?;

// Confirmed: the coin joins the float and the obligation is taken on.
let confirmed = TransferBuilder::new()
    .transfer(PENDING_DEPOSITS, HOT_WALLET, ("0.1", &btc))
    .transfer(CLAIMS, BOB, ("0.1", &btc))
    .reference("confirm-0.1")
    .build()?;
ledger.commit(confirmed).await?;
```

A reorg sends it back out with `pending_deposits -> chain`, and no client balance
was ever touched. This is the general rule of [pending
states](pending-states.md). The ledger has one state, which is committed, so a
workflow state is value parked in an account you control. The status is the
balance of that account, and a status that *is* the money cannot drift from it.

## A trade moves no coin

A client buying 0.04 BTC from another client is three movements, all of them in
the claims tree:

```rust
let trade = TransferBuilder::new()
    .transfer(ALICE, BOB, ("2400.00", &usd))
    .transfer(ALICE, FEES, ("12.00", &usd))
    .transfer(BOB, ALICE, ("0.04", &btc))
    .reference("alice-buys-btc")
    .build()?;
```

Not one satoshi leaves the hot wallet. Each asset conserves on its own, so the
dollar legs balance against the dollar legs and the coin leg against the coin leg.
Alice is debited twice in dollars. Resolve nets that to one debit of 2,412.00
before it selects a posting, so the fee costs one selection pass and not two.

Scope that with a [`Book`](glossary.md#book) and the rule becomes mechanical. A
trading book that lists no custody account makes a trade physically unable to
move coin.

## The floor is an operational control

Custody accounts forbid overdraft, which is the failure a desk actually has. A
client asks to withdraw 0.05 BTC and the hot wallet holds 0.02, because most of
it was swept to cold storage:

```text
refused: insufficient funds: available 0.02000000 BTC, requested 0.05000000 BTC
```

The ledger caught that before anything was broadcast. A top-up from cold storage,
and the same entry lands. The check is the account's own definition. The commit
transaction re-reads it over the rows that survive the spend, so the check is
strict and not best effort.

## A reversal consumes what the original created

`ledger.reverse(&transfer_id)` builds the inverse envelope and commits it through
the same path. For a deposit it extinguishes the claim and sends the cash back,
both legs together.

It consumes the exact postings the original created, so it succeeds only while
those postings are untouched. Once the client has traded, the posting that
carried the deposit is spent, and the reversal is refused as a double spend. The
correction then is a fresh compensating entry and not a reversal. Debit the
client to a write-off account, and take the loss where it belongs. Nothing is
ever deleted or edited either way (see
[ADR-0002](adr/0002-reversal-via-compensating-transfers.md)).

## What an account enforces

Two flags bound the balance, and each names the leg the account may not create.
Validation refuses a forbidden leg from the content of the entry, so no balance
read enforces either bound
([ADR-0034](adr/0034-a-bound-is-a-rule-about-a-leg.md)):

| Flag | Balance | For |
|---|---|---|
| `DEBIT_MUST_NOT_EXCEED_CREDIT` | `>= 0` | A client wallet, a custody account |
| `CREDIT_MUST_NOT_EXCEED_DEBIT` | `<= 0` | A boundary that must never owe outward |

With neither flag the account is unbounded in both directions, so those three
shapes are the whole account model. The ledger records no accounting class and
no normal side, so a report that wants a boundary balance as a positive figure
flips it itself
([ADR-0040](adr/0040-the-ledger-records-no-normal-side.md)).

A direction names one leg and is not a statement about the account: an account
that normally holds credit legs takes debit legs all day.

## Solvency falls out of the structure

Sum the custody tree, sum the claims tree, and put them side by side:

```text
Solvency, custody against claims:
  BTC held 0.05000000 BTC, owed 0.05000000 BTC
  USD held 104500.00 USD, owed 4500.00 USD
    the difference is our own capital: 100000.00 USD
```

Every coin a client is owed is a coin the exchange holds. The fiat surplus is the
working capital the exchange put in itself, which nobody is owed. A desk that was
short shows custody below claims.

The library answers neither figure. A sum across accounts has no shard key, and
its cost grows with the ledger. So every read it offers is bounded by one account
([ADR-0020](adr/0020-every-read-is-account-scoped.md)). The application adds the
per-account reads, or a read model does it off the event stream.

## What a balance cannot tell you

A hot wallet rests at a float by design. Over the example run it took in
0.15000000 BTC, paid out 0.13000000, and rests at 0.02000000. The balance reports
the float and says nothing about the 0.28 that moved.

`turnover(account, asset)` returns the gross debit and the gross credit over the
account's whole history. Both are magnitudes, and neither ever falls. It counts
what the account transacted, and not which postings carried it, so change counts
on neither side and a compaction counts as nothing.

## What you get, and what it costs

What the design buys:

- **Nothing to drift.** No balance field, so no reconciliation job exists to fix
  one.
- **An auditable replay.** Re-apply the transfer log in order and every balance
  reconstructs. The log is the journal.
- **Content-addressed entries.** A `TransferId` is the double-SHA-256 of the
  canonical bytes, so an entry is idempotent on its content and tamper evident.
- **Guards inside the transaction.** Double spend, and freeze and close, are
  re-checked where the postings are written. The two balance bounds need no
  re-check, because they hold from the content of the entry.

What it costs:

- **Postings accumulate.** An account that permits overdraft mints a debit leg
  for every debit, and selection never consumes one, so its live set only grows.
  `compact` folds it, and a balance read folds it in the background past
  `compaction_threshold`.
- **Selection, and change.** An account that may not create the leg which would
  settle its net must prove it holds what it owes, so it picks postings
  largest-first and takes the remainder back. The store answers that prefix and
  not the whole live set (ADR-0037).
- **The duality is yours to model.** Nothing stops you writing the deposit with
  one leg and leaving the books half true.

That last one is the honest limit. Kuatia guarantees that an entry creates no
value out of nothing. It cannot know that your deposit has two sides, and no
conservation ledger can. That part is yours to model, and the two trees are how
you do it.

## Next

- [The exchange chapter](examples/exchange.md) walks the runnable program.
- [Journaling](journaling.md) frames a transfer as a journal entry.
- [Accounting mapping](accounting-mapping.md) maps the classical vocabulary onto
  these types.
- [Pending states](pending-states.md) generalises the unconfirmed-deposit
  pattern.
