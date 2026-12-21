# Kuatia

> **kuatia** (kuatiʼa) is Guaraní for *paper*, *document*, *writing*.

An append-only, auditable, multi-asset [UTXO-style](glossary.md#utxo-model)
ledger library in Rust.

Kuatia models value as **postings**: quantities of one asset on one side of the book, where exactly
one account owns each posting. Per-asset conservation holds over every transfer:
`sum(consumed) == sum(created)`. Double-entry bookkeeping gives the same safety
guarantee as `Σ debits = Σ credits`, and Kuatia states it as a sum of amounts, where a debit and a credit are opposite.
There is no mutable balance field, so an account's balance is always the sum of
its live postings.

A committed transfer is a journal entry. A transfer with several movements is a
compound entry: one balanced event that touches many accounts. It can also touch
many assets, because each asset balances on its own. The append-only transfer
log is the accounting journal. A replay of that log reconstructs every balance,
so the ledger is auditable by construction.

## Two ways value moves

A bound names the leg an account may not create, and selection is how the
account settles a net it cannot create that leg for.

| The account | Covers a net debit by | Covers a net credit by |
|---|---|---|
| forbids overdraft | consuming its credit legs largest-first, or failing | taking a credit leg |
| forbids a surplus | taking a debit leg | consuming its debit legs largest-first, or failing |
| neither | consuming its credit legs, then minting the rest | taking a credit leg |

Per-asset conservation holds every way. A minted pair satisfies it as zero
against zero, because it consumes nothing and the two new legs cancel. The code
and the records call that a mint, or the offset
([ADR-0034](adr/0034-a-bound-is-a-rule-about-a-leg.md)).
[How double entry works](double-entry.md) takes it from there, and the
[balance bounds example](examples/overdraft.md) runs every path.

## How this book is laid out

**Concepts** covers the model: the [architecture](architecture.md) and the
reason for its shape, [accounts](accounts.md), [transfers](transfers.md) with
the resolve algorithm, and [inflight holds](inflight.md).

**[Beside TigerBeetle and Formance](comparison.md)** answers the question a
reader asks first. It takes one currency trade and shows where each debit lands
in each of the three, which turns on one difference: each system forbids a
cross-currency leg in a different place.

**Examples** are worked cases: the [two balance
bounds](examples/overdraft.md), a [Bitcoin
exchange](examples/exchange.md), an [exchange on a credit
line](examples/credit-line.md), a [dealer
desk](examples/runnable.md#a-dealer-desk), a [term
loan](examples/loan.md), a [credit card](examples/credit-card.md), and a
[retail point of sale](examples/retail.md). The [runnable
programs](examples/runnable.md) start with `cargo run`.

**Accounting** maps the model onto practice. [How double entry
works](double-entry.md) states the rule and then models a whole exchange with
it, flow by flow. Beside it sit [journaling](journaling.md) and a term-by-term
[mapping](accounting-mapping.md) from classical double-entry.

**Reference** is the [crate reference](crates.md), the [SQL storage
schema](storage-schema.md) and the [glossary](glossary.md), which defines every
term.

**Decisions** is the [ADR log](adr/README.md). It holds every significant,
hard-to-reverse design decision, with the options that it rejected and the
reason for each. Nobody edits an ADR to reverse a decision. A later ADR
supersedes it.
