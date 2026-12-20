//! The prelude is enough on its own.
//!
//! A caller that pages a query needs the query type, the page type and the
//! record type. Each one used to live behind a second import path, so the one
//! call that needs them was the one call that reached past the prelude. This
//! holds that closed.

#![allow(missing_docs)]

use kuatia::prelude::*;

#[tokio::test]
async fn a_query_pages_from_the_prelude_alone() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::new(InMemoryStore::new());
    let usd = ledger.asset("USD", "$", 2).await?;

    ledger.create_account(Account::new(99)).await?;
    ledger
        .create_account(Account::debit_must_not_exceed_credit(1))
        .await?;
    ledger.transfer(99, 1, ("10.00", &usd), "one").await?;
    ledger.transfer(99, 1, ("20.00", &usd), "two").await?;

    let query = TransferQuery {
        account: Some(1),
        limit: Some(1),
        ..TransferQuery::default()
    };
    let page: Page<TransferRecord> = ledger.query_transfers(&query).await?;
    assert_eq!(page.total, 2);
    assert_eq!(page.items.len(), 1);

    let postings: Page<Posting> = ledger
        .query_postings(&PostingQuery {
            account: 1,
            sub: None,
            asset: None,
            filter: PostingFilter::Live,
            limit: None,
            offset: None,
        })
        .await?;
    assert_eq!(postings.total, 2);

    let events: Vec<LedgerEvent> = ledger.get_events_since(0, 10).await?;
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, LedgerEventKind::TransferCommitted { .. }))
    );

    Ok(())
}
