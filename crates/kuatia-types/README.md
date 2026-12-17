# kuatia-types

Domain types for the kuatia ledger.

Pure data structures with no IO, no async, and minimal dependencies (`serde`,
`bitflags`). This crate is the foundation, and every other kuatia crate depends
on it.

## Key types

| Type | Description |
|------|-------------|
| `AccountId` | Stable account identity, base account plus subaccount |
| `AssetId(u32)` | Asset identifier, and the conservation boundary |
| `TransferId([u8; 32])` | Content-addressed transfer hash |
| `PostingId { transfer, index }` | Posting identity within a transfer |
| `Asset` | A registry row: `{ id, code, symbol, decimals }`, written once and never updated |
| `Amount` | A value and the `Arc<Asset>` it is denominated in. Built only by conversion, so no amount exists without a registered asset |
| `Side` | `Debit` or `Credit`. The side a leg lands on, which the stored sign is derived from |
| `Posting` | A magnitude of one asset on one `Side`, owned by one account. `signed()` applies the side, `from_signed` splits one back |
| `NewPosting` | A posting to create. It carries no id yet, because the id depends on the `TransferId` validation computes |
| `Movement` | One `Amount` moving from one account to another. The amount is always positive, because the side carries the direction |
| `Transfer` | The caller's intent: movements, a book and metadata |
| `Envelope` | The resolved form: the postings to consume and to create |
| `Account` | Versioned entity with flags, book and metadata |
| `AccountFlags` | Lifecycle, the three balance bounds, the declared normal side, and user bits |
| `Book` / `BookId` | Transfer policy scope, which gates the accounts and assets that may participate |
| `PostingState` | Derived from live-index membership: `Live`, `Spent`, `Missing` |
| `ValueDate` | The calendar day an entry takes effect, apart from the day it was committed |

`Cent` is in no public signature. The money vocabulary lives in `kuatia-money`,
and the other crates reach the integer through `kuatia_types::internals`. A
caller reads an amount through `Display`, the checked arithmetic, or
`minor_units() -> i128`.

## The side of a posting

A posting states its side and carries a magnitude, so the direction has one
source and arithmetic cannot invert an entry:

```rust
use kuatia_types::{Asset, AssetId, Amount, Posting, PostingId, Side, TransferId};
use std::sync::Arc;

let usd = Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2));
let id = PostingId { transfer: TransferId([7; 32]), index: 0 };

// A side and a magnitude. A negative magnitude is refused.
let credit = Posting::new(id, 1, Side::Credit, Amount::from((500, Arc::clone(&usd))))?;
assert_eq!(credit.signed().minor_units(), 500);

let debit = Posting::new(id, 1, Side::Debit, Amount::from((500, Arc::clone(&usd))))?;
assert_eq!(debit.signed().minor_units(), -500);

// A storage column keeps the signed value, so a read splits it back.
let (side, magnitude) = Side::split(&Amount::from((-500, usd)))?;
assert_eq!(side, Side::Debit);
assert_eq!(magnitude.minor_units(), 500);
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Traits

- **`ToBytes`**: deterministic binary serialization for content-addressing.
- **`Denominate`**: builds an `Amount` from the asset's side, as `usd.amount(..)`.
