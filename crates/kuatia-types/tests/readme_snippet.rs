//! The snippet in `README.md`, held in place by a test.
//!
//! The README is not included as crate documentation, so nothing else compiles
//! the code it shows. This keeps it honest.

use kuatia_types::{Amount, Asset, AssetId, Direction, Posting, PostingId, TransferId};
use std::sync::Arc;

#[test]
fn the_readme_snippet_holds() -> Result<(), Box<dyn std::error::Error>> {
    let usd = Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2));
    let id = PostingId {
        transfer: TransferId([7; 32]),
        index: 0,
    };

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
    Ok(())
}
