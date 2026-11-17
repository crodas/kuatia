# Kuatia

> **kuatia** (kuatiʼa) is Guaraní for *paper*, *document*, *writing*.

An append-only, auditable, multi-asset UTXO-style ledger library in Rust.

Kuatia models value as **postings**: signed amounts of one asset owned by
exactly one account. A transfer atomically consumes existing postings and
creates new ones, enforcing per-asset conservation (`sum(consumed) ==
sum(created)`). That is the same safety guarantee as double-entry bookkeeping,
`Σ debits = Σ credits`, expressed over signed postings. There are no mutable
balance fields, so an account's balance is always the sum of its live postings.

A committed transfer is a journal entry. A transfer with several movements is a
compound entry, one balanced event touching many accounts and, since each asset
balances independently, many assets. The append-only transfer log is the
accounting journal: replaying it reconstructs every balance, so the ledger is
auditable by construction.

## How this book is laid out

**Concepts** covers the model: the [architecture](architecture.md) and why it
is shaped that way, [accounts](accounts.md), [transfers](transfers.md) and the
resolve algorithm, and [inflight holds](inflight.md).

**Examples** are worked walkthroughs: [overdraft](examples/overdraft.md) and the
shortfall posting, a [currency exchange](examples/exchange.md), a
[retail point of sale](examples/retail.md), and the
[runnable programs](examples/runnable.md) you can `cargo run`.

**Accounting** maps the model onto practice, both as
[journaling](journaling.md) and as a term-by-term
[mapping](accounting-mapping.md) from classical double-entry.

**Reference** is the [crate reference](crates.md), the
[SQL storage schema](storage-schema.md) and the [glossary](glossary.md), which
defines every term.

**Decisions** is the [ADR log](adr/README.md): every significant, hard-to-reverse
design decision, with the options that were rejected and why. An ADR is never
edited to reverse a decision; a later one supersedes it.
