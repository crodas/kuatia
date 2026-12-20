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
| `Amount` | A magnitude, a `Direction` and the `Arc<Asset>` it is denominated in. Built only by conversion, so no amount exists without a registered asset. A bare quantity is a credit |
| `Direction` | `Debit` or `Credit`. Which way an amount points. Equal sides add their magnitudes and opposite sides subtract them |
| `Posting` | A quantity of one asset owned by one account. The amount carries the direction, so `direction()` reads it from there |
| `NewPosting` | A posting to create. It carries no id yet, because the id depends on the `TransferId` validation computes |
| `Movement` | One `Amount` moving from one account to another. The amount must be a credit, because `from` and `to` already say which way it goes |
| `Transfer` | The caller's intent: movements, a book and metadata |
| `Envelope` | The resolved form: the postings to consume and to create |
| `Account` | Versioned entity with flags, book and metadata |
| `AccountFlags` | Lifecycle, the two balance bounds, the declared normal side, and user bits |
| `Book` / `BookId` | Transfer policy scope, which gates the accounts and assets that can take part |
| `PostingState` | Derived from live-index membership: `Live`, `Spent`, `Missing` |
| `ValueDate` | The calendar day an entry takes effect, apart from the day it was committed |

`Cent` is in no public signature. The money vocabulary lives in `kuatia-money`,
and the other crates reach the integer through `kuatia_types::internals`. A
caller reads an amount through `Display`, the checked arithmetic,
`direction()`, or `minor_units() -> i128`, which is the magnitude and never
negative.

## The direction of an amount

An amount states which way it points, so a leg does not restate it. Equal
sides add their magnitudes, and opposite sides subtract them:

```rust
use kuatia_types::{Amount, Asset, AssetId, Direction, Posting, PostingId, TransferId};
use std::sync::Arc;

let usd = Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2));
let id = PostingId { transfer: TransferId([7; 32]), index: 0 };

// A bare quantity is a credit, and `into_debit` points it the other way.
// Either way the amount states the direction, so the posting does not
// restate it, and the magnitude is never negative.
let credit = Posting::new(id, 1, Amount::try_from((500, Arc::clone(&usd)))?);
assert_eq!(credit.direction(), Direction::Credit);
assert_eq!(credit.amount.minor_units(), 500);

let debit = Posting::new(
    id,
    1,
    Amount::try_from((500, Arc::clone(&usd)))?.into_debit(),
);
assert_eq!(debit.direction(), Direction::Debit);
assert_eq!(debit.amount.minor_units(), 500);

// A debit and a credit are opposite, so they do not add. `checked_net` is
// the one operation that combines them, and it subtracts the magnitudes.
let net = debit.amount.checked_net(&credit.amount)?;
assert!(net.is_zero());

// And a printed amount never loses which way it points.
assert_eq!(debit.amount.to_string(), "5.00 USD Dr");
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Traits

- **`ToBytes`**: deterministic binary serialization for content-addressing.
- **`Denominate`**: builds an `Amount` from the asset's side, as `usd.amount(..)`.
