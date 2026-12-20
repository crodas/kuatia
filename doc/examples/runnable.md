# Runnable programs

The programs in `crates/kuatia/examples/` need no setup. `quickstart`,
`fx_desk`, `exchange` and `turnover` run on the in-memory store, so they
need no feature and no database. The other programs open a real SQLite database in
memory through `Ledger::connect`, which the `sqlite` feature re-exports:

```sh
cargo run -p kuatia --example quickstart
cargo run -p kuatia --example fx_desk
cargo run -p kuatia --example exchange
cargo run -p kuatia --example turnover
cargo run -p kuatia --features sqlite --example create_accounts
cargo run -p kuatia --features sqlite --example fund_and_trade
cargo run -p kuatia --features sqlite --example withdraw
cargo run -p kuatia --features sqlite --example overdraft
cargo run -p kuatia --features sqlite --example compaction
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

One account of every shape. Three flags bound the balance, and the ledger
enforces them: a floor at zero and a ceiling at zero. Each is a rule about the
leg an entry may create on the account. One flag declares the side the account is normally on
and enforces nothing. The program also shows the two combinations
`create_account` refuses, and why each refusal says a different thing.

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

Value leaves the ledger through the same verb that brings it in. The program
also reads the boundary account three ways, because its balance of -70.00 is
the one figure a newcomer misreads.

- `balance` gives the signed net.
- `balance_in_normal_side` states the same figure on the account's own side.
- `turnover` gives the 100.00 out and the 30.00 back that the net hides.

```rust
{{#include ../../crates/kuatia/examples/withdraw.rs}}
```

## The balance bounds

An account that permits overdraft covers what it can from its own credit legs
and mints a debit leg for the rest. An account that forbids overdraft must cover
the whole debit from those legs, and it fails with `InsufficientFunds` when it
cannot. An account that forbids a surplus absorbs a credit by consuming a debit
leg it issued, and it fails the same way past what it issued. The [balance
bounds](overdraft.md) chapter describes them.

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

An account that permits overdraft mints a debit leg and does not spend a credit
one. Selection never consumes a debit leg, so its live set only grows. One entry folds the pile into its net; see
[compaction](../architecture.md#compaction). The fold moves no money, so no
balance read changes its answer and `turnover` records nothing for it.

```rust
{{#include ../../crates/kuatia/examples/compaction.rs}}
```

## The turnover, and the normal side

A balance says where an account stands and cannot say how much passed through
it. `turnover` returns the gross pair, and both totals are magnitudes that never
fall. `balance_in_normal_side` states a balance on the side the account is
normally on, so a boundary account reads positive where `balance` reads
negative.

```rust
{{#include ../../crates/kuatia/examples/turnover.rs}}
```

## A Bitcoin exchange

A desk in two trees. Custody answers where the value sits, and claims answer who
is owed it. So a client deposit credits one of each, and it needs two movements
in one entry. Fiat goes to a liquidity provider, the desk sweeps coin to cold
storage, trades move claims and no coin, and both assets leave again. The closing
report compares the two trees, which is a solvency check. The
[exchange](exchange.md) chapter walks through each entry shape.

```rust
{{#include ../../crates/kuatia/examples/exchange.rs}}
```

## A dealer desk

The other side of a trade. The `exchange` program matches two clients, and this
one has the desk quote the rate and take the other side of it, against an
account that stands for its own book. The entry is one transfer of four
movements, and it balances once per asset, so nothing checks the dollars
against the coin. The [exchange](exchange.md#a-dealer-trade-faces-the-desk)
chapter sets the two designs beside each other.

```rust
{{#include ../../crates/kuatia/examples/fx_desk.rs}}
```
