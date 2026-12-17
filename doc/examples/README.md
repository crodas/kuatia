# Examples

| Example | Shows |
|---|---|
| [The balance bounds](overdraft.md) | A debit larger than the balance. It mints a debit leg on an account that permits one, and it fails with `InsufficientFunds` on one that does not. The ceiling refuses a credit |
| [A Bitcoin exchange](exchange.md) | A USD and BTC desk in two trees, custody and claims. A client deposit credits both at once. Fiat goes to a liquidity provider, coin goes to cold storage, both assets leave again, and a solvency check closes the run |
| [Retail point of sale](retail.md) | Inventory as assets, a sale that records the cost of goods sold, cash paid in to a bank |
| [Escrow](../pending-states.md) | An account that holds a workflow state: pay in, then release or refund, then close the drained account |
| [Runnable programs](runnable.md) | The programs in `crates/kuatia/examples/`, taken from source |

The retail chapter is a worked case. The code is real, and the chapter declares
its accounts inline, not inside a program you can run. Every other chapter here
includes a program from source, so `cargo test` compiles the code it shows. The
runnable chapter covers the rest of them: the turnover, the normal side and the
clearing account.
