//! [`BalanceProjectionStore`]: append-only balance cache points (ADR-0019).

use async_trait::async_trait;
use sqlx::Row;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use crate::SqlStore;
use crate::row::{bind_money, row_to_cent};

#[async_trait]
impl BalanceProjectionStore for SqlStore {
    async fn append_balance_projection(
        &self,
        account: &AccountId,
        asset: &AssetId,
        balance: Cent,
        watermark: i64,
    ) -> Result<(), StoreError> {
        // Append-only: mint a fresh monotonic id and insert a new cache point.
        let id = self.autoid.next();
        let sql = format!(
            "INSERT INTO balance_projection (id, account, subaccount, asset, balance, watermark) \
             VALUES ($1, $2, $3, $4, {}, $6)",
            self.dialect.money_bind(5)
        );
        let q = sqlx::query(&sql)
            .bind(id)
            .bind(account.id)
            .bind(account.sub)
            .bind(asset.0 as i32);
        bind_money(q, self.dialect, balance)
            .bind(watermark)
            .execute(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(())
    }

    async fn get_closest_balance_projection(
        &self,
        account: &AccountId,
        asset: &AssetId,
        as_of: i64,
    ) -> Result<Option<BalanceProjection>, StoreError> {
        // Closest at or before `as_of`: the largest watermark not exceeding it,
        // tie-broken by highest id. Row selection, not an aggregate over values.
        let row = sqlx::query(&format!(
            "SELECT id, {}, watermark FROM balance_projection \
             WHERE account = $1 AND subaccount = $2 AND asset = $3 AND watermark <= $4 \
             ORDER BY watermark DESC, id DESC LIMIT 1",
            self.dialect.money_read("balance")
        ))
        .bind(account.id)
        .bind(account.sub)
        .bind(asset.0 as i32)
        .bind(as_of)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| StoreError::Internal(e.to_string()))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: i64 = row
            .try_get("id")
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        let balance = row_to_cent(self.dialect, &row, "balance")?;
        let watermark: i64 = row
            .try_get("watermark")
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(Some(BalanceProjection {
            id,
            account: *account,
            asset: *asset,
            balance,
            watermark,
        }))
    }
}
