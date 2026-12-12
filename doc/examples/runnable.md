# Runnable programs

The programs in `crates/kuatia/examples/` need no setup. `quickstart` runs on
the in-memory store, so it needs no feature and no database. The other programs
open a real SQLite database in memory through `Ledger::connect`, which the
`sqlite` feature re-exports:

```sh
cargo run -p kuatia --example quickstart
cargo run -p kuatia --features sqlite --example create_accounts
cargo run -p kuatia --features sqlite --example fund_and_trade
cargo run -p kuatia --features sqlite --example withdraw
cargo run -p kuatia --features sqlite --example overdraft
cargo run -p kuatia --features sqlite --example inflight_hold
cargo run -p kuatia --features sqlite --example escrow
```

The book includes them below from source, so it shows the code that `cargo test`
compiles.

## Quickstart

Register an asset, open two accounts, fund one account and pay the other. This
is the same source as the quick example in the top-level README, and a test
holds it in place there.

```rust
{{#include ../../crates/kuatia/examples/quickstart.rs}}
```

## Create accounts

```rust
{{#include ../../crates/kuatia/examples/create_accounts.rs}}
```

## Fund and trade

A deposit into two accounts, then a cross-asset trade that settles as one
transfer. Each asset conserves on its own, so a swap needs no special verb.

```rust
{{#include ../../crates/kuatia/examples/fund_and_trade.rs}}
```

## Withdraw

Value leaves the ledger through the same verb that brings it in.

```rust
{{#include ../../crates/kuatia/examples/withdraw.rs}}
```

## The balance constraints

An account that permits overdraft mints a negative posting for its whole debit.
An account that forbids overdraft must cover the debit, and it fails with
`InsufficientFunds` when it cannot. An account that forbids a surplus refuses
the credit that would leave it holding value. The [balance
constraints](overdraft.md) chapter describes all three.

```rust
{{#include ../../crates/kuatia/examples/overdraft.rs}}
```

## Inflight hold

Authorize, confirm and void through a per-destination holding subaccount; see
[inflight holds](../inflight.md).

```rust
{{#include ../../crates/kuatia/examples/inflight_hold.rs}}
```

## Escrow

The [Pending states](../pending-states.md) chapter explains this one.

```rust
{{#include ../../crates/kuatia/examples/escrow.rs}}
```

## Compaction

An account that permits overdraft mints a posting rather than spending one, so
nothing consumes its live set and that set only grows. One entry folds the pile
into its net; see [compaction](../architecture.md#compaction).

```rust
{{#include ../../crates/kuatia/examples/compaction.rs}}
```
