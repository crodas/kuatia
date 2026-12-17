//! The snippet in `README.md`, held in place by a test.
//!
//! The README is not included as crate documentation, so nothing else compiles
//! the code it shows. This keeps it honest.

use kuatia_types::{Amount, Asset, AssetId, Posting, PostingId, Side, TransferId};
use std::sync::Arc;

#[test]
fn the_readme_snippet_holds() -> Result<(), Box<dyn std::error::Error>> {
    let usd = Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2));
    let id = PostingId {
        transfer: TransferId([7; 32]),
        index: 0,
    };

    // A side and a magnitude. A negative magnitude is refused.
    let credit = Posting::new(id, 1, Side::Credit, Amount::from((500, Arc::clone(&usd))))?;
    assert_eq!(credit.signed().minor_units(), 500);

    let debit = Posting::new(id, 1, Side::Debit, Amount::from((500, Arc::clone(&usd))))?;
    assert_eq!(debit.signed().minor_units(), -500);

    // A storage column keeps the signed value, so a read splits it back.
    let (side, magnitude) = Side::split(&Amount::from((-500, usd)))?;
    assert_eq!(side, Side::Debit);
    assert_eq!(magnitude.minor_units(), 500);
    Ok(())
}
