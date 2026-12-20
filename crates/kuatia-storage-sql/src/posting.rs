//! [`PostingStore`]: the immutable posting record plus one `live_postings` hot
//! table whose membership is each posting's state.
//!
//! A posting is in `live_postings` while it is spendable. Once consumed, the
//! row is deleted and the posting stays only in the immutable `postings` table.
//! So the two tables never disagree about what is spent. See the merged live-posting table (merged
//! hot index) and the active and reserved index tables.

use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::Row;
use sqlx::any::AnyRow;

use std::sync::Arc;

use kuatia_storage::error::StoreError;
use kuatia_storage::query::cover_order;
use kuatia_storage::store::*;
use kuatia_types::internals;
use kuatia_types::*;

use crate::SqlStore;
use crate::dialect::Dialect;
use crate::row::{row_to_cent, row_to_posting, transfer_id_to_hex};
use kuatia_types::internals::Cent;

/// The live-balance aggregate over a set of `(account, asset)` keys, one group
/// a key. The sum happens in the database and is exact on both backends
/// (ADR-0013). It folds nothing across accounts, so a grouped read is still
/// account scoped (ADR-0020).
pub(crate) fn live_balances_sql(dialect: Dialect, count: usize) -> String {
    let keys = (0..count)
        .map(|i| {
            let p = 1 + (i as u32) * 3;
            format!(
                "(owner = ${} AND subaccount = ${} AND asset = ${})",
                p,
                p + 1,
                p + 2
            )
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    format!(
        "SELECT owner, subaccount, asset, {} AS total FROM live_postings \
         WHERE {keys} GROUP BY owner, subaccount, asset",
        dialect.money_sum("magnitude", "direction")
    )
}

/// The source table a posting read of the given filter targets. No UNION and no
/// predicate: the live set is exactly the rows of one table.
fn filter_source(filter: PostingFilter) -> &'static str {
    match filter {
        PostingFilter::Live => "live_postings",
        PostingFilter::All => "postings",
    }
}

/// A posting table joined to the asset registry, because a posting carries an
/// amount and an amount carries its asset.
///
/// Left-joined deliberately. An inner join would silently drop a posting whose
/// asset is absent from the registry, which is the one outcome worse than an
/// error. This way the decode fails loudly and says what is wrong. A write of
/// such a posting is already refused a layer up, where a commit resolves every
/// asset it names.
pub(crate) fn joined(table: &str) -> String {
    format!("{table} LEFT JOIN assets ON assets.id = {table}.asset")
}

/// Maximum ids matched by a single statement. `id_predicate` expands to
/// an `OR` of `n` equality pairs. So the constraint that binds is the
/// expression-tree depth limit of SQLite (`SQLITE_MAX_EXPR_DEPTH`, default
/// 1000). A chain of `n` `OR`s reaches that at roughly `n` deep. It caps well
/// before the bind-parameter limits (SQLite 32766, PostgreSQL 65535) that
/// `2 * n (+1)` parameters would hit. `500` stays comfortably under the
/// expression-depth limit; callers that pass more ids are chunked, so the
/// id-batch primitives have no practical ceiling on batch size.
pub(crate) const MAX_IDS_PER_QUERY: usize = 500;

/// Rows the first page of a [`Cover`] read takes.
///
/// A cover names a net and never a row count, so this number is invisible to
/// the contract and a caller never sees it. It exists because neither backend
/// can sum a window exactly: `kuatia_i128_sum` is a plain aggregate and not a
/// window function, so no single statement can stop at the row that covers the
/// net. Largest-first makes a covering prefix one or two legs in the ordinary
/// case, and a page shorter than this *is* the whole eligible set, so the
/// second statement is rare.
const COVER_PAGE: u32 = 64;

/// Build a portable predicate for a set of posting ids:
/// `(transfer_id = $s AND idx = $s+1) OR (transfer_id = $s+2 AND idx = $s+3) ...`
/// from placeholder `$start` on. Row-value `IN ((a, b), ...)` is not portable
/// across SQLite and PostgreSQL; an `OR` of equality pairs is. The caller binds
/// each id as `(hex(transfer), idx as i16)` in order, to match the placeholder
/// sequence. `ids` must be non-empty and no longer than [`MAX_IDS_PER_QUERY`];
/// larger sets are split into chunks by the caller.
pub(crate) fn id_predicate(count: usize, start: u32) -> String {
    predicate_with("", count, start)
}

/// [`id_predicate`] with every column qualified by `alias`, for a statement that
/// names both posting tables and would otherwise read `transfer_id` as
/// ambiguous.
pub(crate) fn aliased_id_predicate(alias: &str, count: usize, start: u32) -> String {
    predicate_with(&format!("{alias}."), count, start)
}

fn predicate_with(prefix: &str, count: usize, start: u32) -> String {
    (0..count)
        .map(|i| {
            let p = start + (i as u32) * 2;
            format!(
                "({prefix}transfer_id = ${} AND {prefix}idx = ${})",
                p,
                p + 1
            )
        })
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Maximum rows written by a single multi-row `INSERT`. This is a bind budget
/// and not a row count. The widest insert binds seven parameters a row, so `100`
/// stays far under the parameter limits (SQLite 32766, PostgreSQL 65535). A
/// `VALUES` list is flat, so the expression-depth limit that caps
/// [`MAX_IDS_PER_QUERY`] does not apply here. Callers chunk.
pub(crate) const MAX_ROWS_PER_INSERT: usize = 100;

/// Build the `VALUES` list of a multi-row insert of `rows` tuples, `width`
/// placeholders each, from `$start` on: `($1, $2), ($3, $4) ...`. The caller
/// binds each row's columns in order, to match the placeholder sequence.
pub(crate) fn values_list(rows: usize, width: u32, start: u32) -> String {
    (0..rows)
        .map(|r| {
            let base = start + (r as u32) * width;
            let cols = (0..width)
                .map(|c| format!("${}", base + c))
                .collect::<Vec<_>>()
                .join(", ");
            format!("({cols})")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The same list for a posting insert. The sixth of the seven columns is a
/// magnitude and must carry the cast [`Dialect::money_bind`] adds, and the
/// seventh is its direction, which needs none. The caller binds the five plain
/// columns and then the pair through [`bind_amount`](crate::row::bind_amount),
/// in that order.
pub(crate) fn posting_values(rows: usize, start: u32, dialect: Dialect) -> String {
    (0..rows)
        .map(|r| {
            let base = start + (r as u32) * 7;
            let plain = (0..5)
                .map(|c| format!("${}", base + c))
                .collect::<Vec<_>>()
                .join(", ");
            format!("({plain}, {}, ${})", dialect.money_bind(base + 5), base + 6)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Cut an ordered read down to the prefix a cover net asks for.
///
/// The statement already answered in that order, so this only ever cuts a tail
/// off. It runs anyway, because a page that crossed the whole eligible set
/// still has to come back as the prefix and not as everything.
fn take_cover(postings: Vec<Posting>, net: &Amount) -> Result<Vec<Posting>, StoreError> {
    let order = cover_order(&postings, net)?;
    let mut kept: Vec<Option<Posting>> = postings.into_iter().map(Some).collect();
    order
        .into_iter()
        .map(|at| {
            kept[at]
                .take()
                .ok_or_else(|| StoreError::Internal("cover order named one leg twice".into()))
        })
        .collect()
}

impl SqlStore {
    /// One account's postings, optionally narrowed to the side and the order a
    /// cover net asks for and cut by `limit`.
    ///
    /// The ordered form keeps the range predicate even though the order
    /// implies it, because without it a `LIMIT` fills up with rows of the other
    /// side.
    async fn account_postings(
        &self,
        id: i64,
        sub: Option<i64>,
        scope: PostingScope<'_>,
        state: PostingFilter,
        limit: Option<u32>,
    ) -> Result<Vec<Posting>, StoreError> {
        // Build the predicate dynamically: `sub == None` spans every subaccount
        // of `id`, `Some(s)` restricts to one. The subaccount is compared only
        // for equality, never as a magnitude.
        let asset = scope.asset();
        let cover = scope.cover();
        let source = filter_source(state);
        let mut sql = format!(
            "SELECT {} FROM {} WHERE {source}.owner = $1",
            self.dialect.posting_columns(),
            joined(source)
        );
        let mut placeholder = 2u32;
        if sub.is_some() {
            sql.push_str(&format!(" AND {source}.subaccount = ${placeholder}"));
            placeholder += 1;
        }
        if asset.is_some() {
            sql.push_str(&format!(" AND {source}.asset = ${placeholder}"));
            placeholder += 1;
        }
        match cover {
            // The side is an equality on the direction column, and the order is
            // the magnitude, descending on both sides of the book. The
            // predicate stays beside the order because without it a `LIMIT`
            // fills up with legs of the other side.
            //
            // The magnitude is qualified in the order: on PostgreSQL it is
            // selected as `CAST(magnitude AS TEXT) AS magnitude`, and a bare
            // `magnitude` in an `ORDER BY` binds to that output name first,
            // which would order two decimal strings and put "9" above "100".
            //
            // The direction takes no cast, because `sqlx::Any` has an integer
            // kind and `SMALLINT` accepts one on both backends. A row of
            // magnitude zero on the debit side is unreachable: `Amount` makes
            // every zero a credit, so no write produces one.
            Some(_) => {
                sql.push_str(&format!(" AND {source}.direction = ${placeholder}"));
                sql.push_str(&format!(
                    " ORDER BY {source}.magnitude DESC, {source}.transfer_id, {source}.idx"
                ));
            }
            // Deterministic order by the posting primary key, matching
            // `query_postings`, so callers (and pagination built on top) see a
            // stable sequence.
            None => sql.push_str(&format!(" ORDER BY {source}.transfer_id, {source}.idx")),
        }
        if let Some(limit) = limit {
            sql.push_str(&format!(" LIMIT {limit}"));
        }

        let mut q = sqlx::query(&sql).bind(id);
        if let Some(s) = sub {
            q = q.bind(s);
        }
        if let Some(a) = asset {
            q = q.bind(a.0 as i32);
        }
        if let Some(net) = cover {
            q = q.bind(Dialect::direction_code(net.direction()));
        }

        let rows = q
            .fetch_all(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        rows.iter()
            .map(|row| row_to_posting(self.dialect, row))
            .collect()
    }
}

#[async_trait]
impl PostingStore for SqlStore {
    async fn get_postings(&self, ids: &[PostingId]) -> Result<Vec<Posting>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        // Set-based query per chunk instead of one probe per id, reusing the
        // portable `id_predicate` and binding each id in order as
        // `(hex(transfer), idx as i16)`. Chunked so a large batch never exceeds
        // the backend's bind-parameter limit (see `MAX_IDS_PER_QUERY`).
        let mut found: HashMap<(String, i16), Posting> = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(MAX_IDS_PER_QUERY) {
            let sql = format!(
                "SELECT {} FROM {} WHERE {}",
                self.dialect.posting_columns(),
                joined("postings"),
                id_predicate(chunk.len(), 1)
            );
            let mut q = sqlx::query(&sql);
            for id in chunk {
                q = q
                    .bind(transfer_id_to_hex(&id.transfer))
                    .bind(id.index as i16);
            }
            let rows = q
                .fetch_all(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;

            // Index the fetched postings by the same `(hex, idx)` key that was bound.
            for row in &rows {
                let posting = row_to_posting(self.dialect, row)?;
                let key = (
                    transfer_id_to_hex(&posting.id.transfer),
                    posting.id.index as i16,
                );
                found.insert(key, posting);
            }
        }

        // Return in input order, erroring on the first id absent from the batch
        // (matching the per-id lookup's `NotFound` semantics).
        let mut result = Vec::with_capacity(ids.len());
        for id in ids {
            let key = (transfer_id_to_hex(&id.transfer), id.index as i16);
            let posting = found
                .get(&key)
                .ok_or_else(|| StoreError::NotFound(format!("posting {id:?}")))?;
            result.push(posting.clone());
        }
        Ok(result)
    }

    /// The primary key is `(transfer_id, idx)`, so the keyset predicate is the
    /// lexicographic one on that pair. It is written out rather than as a row
    /// comparison, because SQLite and PostgreSQL disagree on the latter under
    /// `sqlx::Any`.
    async fn page_live_postings(
        &self,
        after: Option<PostingId>,
        limit: u32,
    ) -> Result<Vec<Posting>, StoreError> {
        let mut sql = format!(
            "SELECT {} FROM {}",
            self.dialect.posting_columns(),
            joined("live_postings")
        );
        if after.is_some() {
            sql.push_str(" WHERE (transfer_id > $1 OR (transfer_id = $1 AND idx > $2))");
        }
        sql.push_str(&format!(" ORDER BY transfer_id, idx LIMIT {limit}"));

        let mut q = sqlx::query(&sql);
        if let Some(after) = after {
            q = q
                .bind(transfer_id_to_hex(&after.transfer))
                .bind(after.index as i16);
        }
        let rows = q
            .fetch_all(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        rows.iter()
            .map(|row| row_to_posting(self.dialect, row))
            .collect()
    }

    async fn get_postings_by_account(
        &self,
        id: i64,
        sub: Option<i64>,
        scope: PostingScope<'_>,
        state: PostingFilter,
    ) -> Result<Vec<Posting>, StoreError> {
        let Some(cover_net) = scope.cover() else {
            return self.account_postings(id, sub, scope, state, None).await;
        };
        // Largest first, so the first page usually holds the whole covering
        // prefix. A short page is the whole eligible set by definition, so only
        // a full one that still falls short needs the unlimited read. That
        // matters most for the account a cover saves the most on: it holds
        // nothing on this side, so the page comes back empty and no second
        // query follows.
        let page = self
            .account_postings(id, sub, scope, state, Some(COVER_PAGE))
            .await?;
        let net = internals::magnitude(cover_net);
        let covered = Cent::checked_sum(page.iter().map(|p| internals::magnitude(&p.amount)))
            .map_err(|_| StoreError::Internal("cover overflow".into()))?;
        if covered >= net || (page.len() as u32) < COVER_PAGE {
            return take_cover(page, cover_net);
        }
        let all = self.account_postings(id, sub, scope, state, None).await?;
        take_cover(all, cover_net)
    }

    /// One grouped aggregate for the sums, then one registry read for every
    /// distinct asset. The registry cannot be joined: the aggregate collapses
    /// the rows, so there is no asset column left to project, and a zero
    /// balance has no row to take one from.
    async fn live_balances(
        &self,
        keys: &[(AccountId, AssetId)],
    ) -> Result<Vec<Amount>, StoreError> {
        let mut totals: HashMap<(AccountId, AssetId), Cent> = HashMap::with_capacity(keys.len());
        for chunk in keys.chunks(MAX_IDS_PER_QUERY) {
            let sql = live_balances_sql(self.dialect, chunk.len());
            let mut q = sqlx::query(&sql);
            for (account, asset) in chunk {
                q = q.bind(account.id).bind(account.sub).bind(asset.0 as i32);
            }
            let rows = q
                .fetch_all(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            for row in &rows {
                let owner: i64 = row
                    .try_get("owner")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let subaccount: i64 = row
                    .try_get("subaccount")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let asset: i32 = row
                    .try_get("asset")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let total = row_to_cent(self.dialect, row, "total")?;
                totals.insert(
                    (
                        AccountId::with_sub(owner, subaccount),
                        AssetId::new(asset as u32),
                    ),
                    total,
                );
            }
        }

        let mut wanted: Vec<AssetId> = keys.iter().map(|(_, asset)| *asset).collect();
        wanted.sort();
        wanted.dedup();
        let definitions: HashMap<AssetId, Arc<Asset>> = self
            .get_assets(&wanted)
            .await?
            .into_iter()
            .map(|asset| (asset.id, Arc::new(asset)))
            .collect();

        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            let definition = definitions
                .get(&key.1)
                .ok_or_else(|| StoreError::NotFound(format!("asset {:?}", key.1)))?;
            let total = totals.get(key).copied().unwrap_or_default();
            out.push(internals::from_signed(Arc::clone(definition), total));
        }
        Ok(out)
    }

    async fn live_posting_count(
        &self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<u64, StoreError> {
        // Counts rows, not money, so it needs none of the amount codec and
        // seeks `idx_live_owner` the same way the aggregate does.
        let row = sqlx::query(
            "SELECT COUNT(*) AS rows_live FROM live_postings \
             WHERE owner = $1 AND subaccount = $2 AND asset = $3",
        )
        .bind(account.id)
        .bind(account.sub)
        .bind(asset.0 as i32)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| StoreError::Internal(e.to_string()))?;
        let count: i64 = row
            .try_get("rows_live")
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(count.max(0) as u64)
    }

    async fn get_posting_states(&self, ids: &[PostingId]) -> Result<Vec<PostingState>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        // One set-based query per chunk. `postings` holds every id ever written,
        // so a row absent from it is Missing, and the left-joined live row is
        // what separates Live from Spent. Reuses the portable `id_predicate` (an
        // OR of equality pairs; row-value `IN` is not portable across SQLite and
        // PostgreSQL), binding each id as `(hex, idx)`.

        // Key membership by the same `(hex, idx)` values that were bound, so the
        // per-id lookup below matches without decoding transfer ids back.
        let row_key = |row: &AnyRow| -> Result<(String, i16), StoreError> {
            let transfer_id: String = row
                .try_get("transfer_id")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            let idx: i16 = row
                .try_get("idx")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            Ok((transfer_id, idx))
        };

        // `present` is every id in the immutable record, which is what tells
        // Spent (present, not live) from Missing (absent).
        let mut live: std::collections::HashSet<(String, i16)> = std::collections::HashSet::new();
        let mut present: std::collections::HashSet<(String, i16)> =
            std::collections::HashSet::new();

        for chunk in ids.chunks(MAX_IDS_PER_QUERY) {
            let sql = format!(
                "SELECT p.transfer_id, p.idx, l.transfer_id AS live_id \
                 FROM postings p LEFT JOIN live_postings l \
                 ON l.transfer_id = p.transfer_id AND l.idx = p.idx \
                 WHERE {}",
                aliased_id_predicate("p", chunk.len(), 1)
            );
            let mut q = sqlx::query(&sql);
            for id in chunk {
                q = q
                    .bind(transfer_id_to_hex(&id.transfer))
                    .bind(id.index as i16);
            }
            let rows = q
                .fetch_all(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            for row in &rows {
                let key = row_key(row)?;
                let live_id: Option<String> = row
                    .try_get("live_id")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                if live_id.is_some() {
                    live.insert(key.clone());
                }
                present.insert(key);
            }
        }

        // Reconstruct each id's state in input order, live before spent before
        // missing, so a duplicated id resolves to the same state both times.
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let key = (transfer_id_to_hex(&id.transfer), id.index as i16);
            out.push(if live.contains(&key) {
                PostingState::Live
            } else if present.contains(&key) {
                PostingState::Spent
            } else {
                PostingState::Missing
            });
        }
        Ok(out)
    }

    async fn query_postings(&self, query: &PostingQuery) -> Result<Page<Posting>, StoreError> {
        let (where_clause, count_clause) = {
            let source = filter_source(query.filter);
            let mut w = String::from("WHERE owner = $1");
            let mut idx = 2u32;
            if query.sub.is_some() {
                w.push_str(&format!(" AND subaccount = ${idx}"));
                idx += 1;
            }
            if query.asset.is_some() {
                w.push_str(&format!(" AND asset = ${idx}"));
            }
            let c = format!("SELECT COUNT(*) as cnt FROM {source} {w}");
            let (offset, limit) = kuatia_storage::query::window(query.offset, query.limit);
            // Order by the posting primary key so pagination is deterministic:
            // without it LIMIT/OFFSET could skip or repeat rows across pages.
            w.push_str(&format!(
                " ORDER BY transfer_id, idx LIMIT {limit} OFFSET {offset}"
            ));
            (
                format!(
                    "SELECT {} FROM {} {w}",
                    self.dialect.posting_columns(),
                    joined(source)
                ),
                c,
            )
        };

        // Build count query
        let mut count_q = sqlx::query(&count_clause).bind(query.account);
        if let Some(s) = query.sub {
            count_q = count_q.bind(s);
        }
        if let Some(ref a) = query.asset {
            count_q = count_q.bind(a.0 as i32);
        }
        let count_row = count_q
            .fetch_one(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        let total: i64 = count_row
            .try_get("cnt")
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        // Build data query
        let mut data_q = sqlx::query(&where_clause).bind(query.account);
        if let Some(s) = query.sub {
            data_q = data_q.bind(s);
        }
        if let Some(ref a) = query.asset {
            data_q = data_q.bind(a.0 as i32);
        }
        let rows = data_q
            .fetch_all(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        let items: Vec<Posting> = rows
            .iter()
            .map(|row| row_to_posting(self.dialect, row))
            .collect::<Result<_, _>>()?;
        Ok(Page {
            items,
            total: total as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_list_numbers_each_row_in_order() {
        assert_eq!(values_list(1, 4, 1), "($1, $2, $3, $4)");
        assert_eq!(
            values_list(3, 4, 1),
            "($1, $2, $3, $4), ($5, $6, $7, $8), ($9, $10, $11, $12)"
        );
    }

    #[test]
    fn aliased_id_predicate_qualifies_both_columns() {
        assert_eq!(
            aliased_id_predicate("p", 2, 1),
            "(p.transfer_id = $1 AND p.idx = $2) OR (p.transfer_id = $3 AND p.idx = $4)"
        );
        assert_eq!(
            id_predicate(2, 1),
            "(transfer_id = $1 AND idx = $2) OR (transfer_id = $3 AND idx = $4)"
        );
    }

    /// The magnitude takes the cast and the direction beside it takes none, so
    /// the pair is one placeholder of each kind per row.
    #[test]
    fn posting_values_casts_only_the_magnitude() {
        assert_eq!(
            posting_values(2, 1, Dialect::Sqlite),
            "($1, $2, $3, $4, $5, $6, $7), ($8, $9, $10, $11, $12, $13, $14)"
        );
        assert_eq!(
            posting_values(2, 1, Dialect::Postgres),
            "($1, $2, $3, $4, $5, CAST($6 AS NUMERIC), $7), \
             ($8, $9, $10, $11, $12, CAST($13 AS NUMERIC), $14)"
        );
    }
}
