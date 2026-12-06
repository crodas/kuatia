//! The filter and page primitives every [`Store`](crate::store::Store) backend
//! shares, stated once above the trait seam.
//!
//! The `query_transfers`/`query_postings` of a backend does only what is
//! genuinely backend-specific. That is the load of the candidate records,
//! through an account index, a store-wide scan, or a SQL `LIMIT` push-down.
//! Everything after that is the same contract on every backend, and it lives
//! here. That is the time-window and book predicate, plus the `total` and the
//! `skip`/`take` cut.

use crate::store::{Page, TransferQuery, TransferRecord};

/// Keep only the transfers that match the time-window and book predicates of a
/// query.
///
/// The account and subaccount filter is *not* applied here. A backend narrows
/// to the accounts that take part when it loads candidates, through an
/// in-memory participation index or the SQL `transfer_accounts` join. That
/// filter is the one a backend can push down. This covers every predicate that
/// is left, so both backends agree on the contract.
pub fn filter_transfers(
    records: Vec<TransferRecord>,
    query: &TransferQuery,
) -> Vec<TransferRecord> {
    records
        .into_iter()
        .filter(|r| {
            if let Some(from) = query.from_ts
                && r.created_at < from
            {
                return false;
            }
            if let Some(to) = query.to_ts
                && r.created_at >= to
            {
                return false;
            }
            if let Some(from) = query.from_value_date
                && r.envelope.value_date().is_none_or(|d| d < from)
            {
                return false;
            }
            if let Some(to) = query.to_value_date
                && r.envelope.value_date().is_none_or(|d| d >= to)
            {
                return false;
            }
            if let Some(book) = query.book
                && r.envelope.book() != book
            {
                return false;
            }
            true
        })
        .collect()
}

/// The effective `(offset, limit)` window from the optional bounds of a query.
/// Offset defaults to 0, and limit to unbounded. One definition, shared by the
/// in-memory [`paginate`] cut and the SQL `LIMIT`/`OFFSET` push-down. So the
/// two agree on what an absent bound means, and neither states the defaults
/// again.
pub fn window(offset: Option<u32>, limit: Option<u32>) -> (u32, u32) {
    (offset.unwrap_or(0), limit.unwrap_or(u32::MAX))
}

/// Cut a fully-filtered, ordered record set into one page: `total` is the
/// pre-pagination count (see [`Page`]), then apply the [`window`] (skip
/// `offset`, take `limit`).
///
/// A caller that pushes `LIMIT`/`OFFSET` into the store (SQL `query_postings`,
/// for one) builds its own [`Page`] and skips this. It exists for the backends
/// that hold the full candidate set in memory.
pub fn paginate<T>(records: Vec<T>, offset: Option<u32>, limit: Option<u32>) -> Page<T> {
    let total = records.len() as u64;
    let (offset, limit) = window(offset, limit);
    let items = records
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .collect();
    Page { items, total }
}
