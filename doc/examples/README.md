# Examples

| Example | Shows |
|---|---|
| [The balance bounds](overdraft.md) | A debit larger than the balance. It mints a debit leg on an account that permits one, and it fails with `InsufficientFunds` on one that does not. The ceiling refuses a credit |
| [A Bitcoin exchange](exchange.md) | A USD and BTC desk in two trees, custody and claims. A client deposit credits both at once. Fiat goes to a liquidity provider, coin goes to cold storage, both assets leave again, and a solvency check closes the run |
| [An exchange on a credit line](credit-line.md) | The same desk on a provider credit line. An order reserves customer euros and credit capacity in one transaction, a fill is a confirm, and the euro settlement runs over days and can bounce |
| [A term loan](loan.md) | The other side of a credit relationship. Cash becomes a claim and crosses no boundary, interest accrues against an income boundary, an instalment retires several claims at once, and a ceiling account holds a receipt nobody has allocated yet |
| [A credit card](credit-card.md) | Revolving credit on a card. A limit is capacity a purchase spends, so a purchase past it is refused and no account holds a limit field. A statement bills the minimum into buckets of its own, a short payment leaves the shortfall there, and a chargeback is the one reversal in the book |
| [Retail point of sale](retail.md) | Inventory as assets, a sale that records the cost of goods sold, cash paid in to a bank |
| [Escrow](../pending-states.md) | An account that holds a workflow state: pay in, then release or refund, then close the drained account |
| [Runnable programs](runnable.md) | The programs in `crates/kuatia/examples/`, taken from source |

The retail chapter is a worked case. The code is real, and the chapter declares
its accounts inline, not inside a program you can run. Every other chapter here
includes a program from source, so `cargo test` compiles the code it shows. The
runnable chapter covers the rest of them: the turnover and the normal side.
