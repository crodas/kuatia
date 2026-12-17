# Kuatia

> **kuatia** (kuatiʼa) is Guaraní for *paper*, *document*, *writing*.

An append-only, auditable, multi-asset UTXO-style ledger library in Rust.

Kuatia models value as **postings**: quantities of one asset on one side of the book, where exactly
one account owns each posting. A transfer atomically consumes the postings that
exist and creates new ones. Per-asset conservation holds over every transfer:
`sum(consumed) == sum(created)`. Double-entry bookkeeping gives the same safety
guarantee as `Σ debits = Σ credits`, and Kuatia states it over the signed form of each posting leg.
There is no mutable balance field, so an account's balance is always the sum of
its live postings.

A committed transfer is a journal entry. A transfer with several movements is a
compound entry: one balanced event that touches many accounts. It can also touch
many assets, because each asset balances on its own. The append-only transfer
log is the accounting journal. A replay of that log reconstructs every balance,
so the ledger is auditable by construction.

## How this book is laid out

**Concepts** covers the model: the [architecture](architecture.md) and the
reason for its shape, [accounts](accounts.md), [transfers](transfers.md) with
the resolve algorithm, and [inflight holds](inflight.md).

**Examples** are worked cases: the [two balance
bounds](examples/overdraft.md), a [Bitcoin
exchange](examples/exchange.md), and a [retail
point of sale](examples/retail.md). The [runnable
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
