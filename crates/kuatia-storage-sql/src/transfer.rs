//! [`TransferStore`]: committed envelope records and their account index.

use async_trait::async_trait;
use sqlx::Row;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use crate::SqlStore;
use crate::row::{deserialize_json, transfer_id_to_hex};

/// Decode the `canonical_version` column, which migration 018 added as
/// nullable. A row written before it reads as `None`, and the audit walk calls
/// such a row unverifiable rather than tampered (ADR-0031). The column is
/// `SMALLINT`, so it decodes through `i16` and narrows.
fn canonical_version_of(row: &sqlx::any::AnyRow) -> Result<Option<u8>, StoreError> {
    let raw: Option<i16> = row
        .try_get("canonical_version")
        .map_err(|e| StoreError::Internal(e.to_string()))?;
    raw.map(|v| {
        u8::try_from(v).map_err(|_| {
            StoreError::Internal(format!("canonical_version {v} is outside a version byte"))
        })
    })
    .transpose()
}

#[async_trait]
impl TransferStore for SqlStore {
    async fn get_transfer(&self, id: &TransferId) -> Result<Option<TransferRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT transfer, receipt, created_at, canonical_version FROM transfers WHERE id = $1",
        )
        .bind(transfer_id_to_hex(id))
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| StoreError::Internal(e.to_string()))?;

        match row {
            None => Ok(None),
            Some(row) => {
                let transfer_json: String = row
                    .try_get("transfer")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let receipt_json: String = row
                    .try_get("receipt")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let created_at: i64 = row
                    .try_get("created_at")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                Ok(Some(TransferRecord {
                    envelope: deserialize_json(&transfer_json)?,
                    receipt: deserialize_json(&receipt_json)?,
                    created_at,
                    canonical_version: canonical_version_of(&row)?,
                }))
            }
        }
    }

    async fn get_transfers_for_account(
        &self,
        id: i64,
        sub: Option<i64>,
    ) -> Result<Vec<TransferRecord>, StoreError> {
        // `sub == None` spans every subaccount of `id`; `Some(s)` restricts to
        // one. The subaccount is matched only for equality.
        let mut sql = String::from(
            "SELECT t.id, t.transfer, t.receipt, t.created_at, t.canonical_version FROM transfers t INNER JOIN transfer_accounts ta ON t.id = ta.transfer_id WHERE ta.account_id = $1",
        );
        if sub.is_some() {
            sql.push_str(" AND ta.subaccount = $2");
        }
        sql.push_str(" ORDER BY t.created_at");

        let mut q = sqlx::query(&sql).bind(id);
        if let Some(s) = sub {
            q = q.bind(s);
        }
        let rows = q
            .fetch_all(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        let mut result = Vec::with_capacity(rows.len());
        for row in &rows {
            let transfer_json: String = row
                .try_get("transfer")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            let receipt_json: String = row
                .try_get("receipt")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            let created_at: i64 = row
                .try_get("created_at")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            result.push(TransferRecord {
                envelope: deserialize_json(&transfer_json)?,
                receipt: deserialize_json(&receipt_json)?,
                created_at,
                canonical_version: canonical_version_of(row)?,
            });
        }
        Ok(result)
    }

    async fn query_transfers(
        &self,
        query: &TransferQuery,
    ) -> Result<Page<TransferRecord>, StoreError> {
        // Push every predicate into SQL so the database returns only the
        // requested page, not the whole table (or the account's whole history).
        // This is what bounds the `balance()` tail scan by the watermark
        // (ADR-0011): `fold_tail` passes `from_ts = Some(watermark + 1)`, and
        // that lower bound now reaches the DB instead of being applied in Rust
        // after loading everything. Every bound is an `i64`, so they collect into
        // one ordered bind list. The account join is only added when an account
        // is requested (subaccount narrows within it).
        let from_clause = if query.account.is_some() {
            "FROM transfers t INNER JOIN transfer_accounts ta ON t.id = ta.transfer_id"
        } else {
            "FROM transfers t"
        };
        // With an account, the time window reads the copy on the participation
        // row, so `idx_xfer_acct_time(account_id, subaccount, created_at)`
        // covers the account and the window together. On `transfers.created_at`
        // no index could serve both, and the plan scanned the account's whole
        // history (migration 016). The two columns are written in one
        // transaction and never updated, so they hold the same instant.
        let time_column = if query.account.is_some() {
            "ta.created_at"
        } else {
            "t.created_at"
        };

        let mut conds: Vec<String> = Vec::new();
        let mut binds: Vec<i64> = Vec::new();
        let mut p = 1u32;
        if let Some(account) = query.account {
            conds.push(format!("ta.account_id = ${p}"));
            binds.push(account);
            p += 1;
            if let Some(sub) = query.sub {
                conds.push(format!("ta.subaccount = ${p}"));
                binds.push(sub);
                p += 1;
            }
        }
        if let Some(from) = query.from_ts {
            conds.push(format!("{time_column} >= ${p}"));
            binds.push(from);
            p += 1;
        }
        if let Some(to) = query.to_ts {
            conds.push(format!("{time_column} < ${p}"));
            binds.push(to);
            p += 1;
        }
        // A row with no value date is valued the day it was booked, so it is
        // outside any explicit value-date window rather than inside every one.
        if let Some(from) = query.from_value_date {
            conds.push(format!("t.value_date >= ${p}"));
            binds.push(from.days());
            p += 1;
        }
        if let Some(to) = query.to_value_date {
            conds.push(format!("t.value_date < ${p}"));
            binds.push(to.days());
            p += 1;
        }
        if let Some(book) = query.book {
            conds.push(format!("t.book = ${p}"));
            binds.push(book.0);
        }
        let where_sql = if conds.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conds.join(" AND "))
        };

        let (offset, limit) = kuatia_storage::query::window(query.offset, query.limit);
        let data_sql = format!(
            "SELECT t.transfer, t.receipt, t.created_at, t.canonical_version {from_clause}{where_sql} \
             ORDER BY {time_column} LIMIT {limit} OFFSET {offset}"
        );
        let mut data_q = sqlx::query(&data_sql);
        for b in &binds {
            data_q = data_q.bind(*b);
        }
        let rows = data_q
            .fetch_all(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        // An unpaged read that came back short has already counted itself, so
        // the `COUNT(*)` would scan the same window a second time for a number
        // the rows give. The balance tail fold is exactly that read, and it
        // never looks at `total`.
        let total: i64 = if offset == 0 && (rows.len() as u64) < u64::from(limit) {
            rows.len() as i64
        } else {
            let count_sql = format!("SELECT COUNT(*) as cnt {from_clause}{where_sql}");
            let mut count_q = sqlx::query(&count_sql);
            for b in &binds {
                count_q = count_q.bind(*b);
            }
            count_q
                .fetch_one(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?
                .try_get("cnt")
                .map_err(|e| StoreError::Internal(e.to_string()))?
        };

        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            let transfer_json: String = row
                .try_get("transfer")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            let receipt_json: String = row
                .try_get("receipt")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            let created_at: i64 = row
                .try_get("created_at")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            items.push(TransferRecord {
                envelope: deserialize_json(&transfer_json)?,
                receipt: deserialize_json(&receipt_json)?,
                created_at,
                canonical_version: canonical_version_of(row)?,
            });
        }
        Ok(Page {
            items,
            total: total as u64,
        })
    }
}
