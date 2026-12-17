//! [`BalanceProjectionStore`]: append-only balance cache points (ADR-0013).

use std::sync::Arc;

use async_trait::async_trait;
use sqlx::Row;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use kuatia_types::internals;

use crate::SqlStore;
use crate::row::{bind_money, row_to_asset, row_to_cent};

#[async_trait]
impl BalanceProjectionStore for SqlStore {
    async fn append_balance_projection(
        &self,
        account: &AccountId,
        point: BalanceCachePoint,
    ) -> Result<(), StoreError> {
        let asset = point.balance.asset_id();
        // Append-only: mint a fresh monotonic id and insert a new cache point.
        let id = self.autoid.next();
        let sql = format!(
            "INSERT INTO balance_projection \
             (id, account, subaccount, asset, balance, debit_total, credit_total, watermark) \
             VALUES ($1, $2, $3, $4, {}, {}, {}, $8)",
            self.dialect.money_bind(5),
            self.dialect.money_bind(6),
            self.dialect.money_bind(7)
        );
        let q = sqlx::query(&sql)
            .bind(id)
            .bind(account.id)
            .bind(account.sub)
            .bind(asset.0 as i32);
        let q = bind_money(q, self.dialect, internals::cent(&point.balance));
        let q = bind_money(q, self.dialect, internals::cent(&point.debit_total));
        bind_money(q, self.dialect, internals::cent(&point.credit_total))
            .bind(point.watermark)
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
        // Joined to the registry for the same reason a posting read is: the
        // cache point holds an amount, and an amount holds its asset.
        let row = sqlx::query(&format!(
            "SELECT balance_projection.id, assets.data AS asset_def, {}, {}, {}, watermark \
             FROM balance_projection \
             LEFT JOIN assets ON assets.id = balance_projection.asset \
             WHERE account = $1 AND subaccount = $2 AND asset = $3 AND watermark <= $4 \
             ORDER BY watermark DESC, balance_projection.id DESC LIMIT 1",
            self.dialect.money_read("balance"),
            self.dialect.money_read("debit_total"),
            self.dialect.money_read("credit_total")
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
        let definition = row_to_asset(&row)?;
        let balance = internals::amount(
            Arc::clone(&definition),
            row_to_cent(self.dialect, &row, "balance")?,
        );
        let debit_total = internals::amount(
            Arc::clone(&definition),
            row_to_cent(self.dialect, &row, "debit_total")?,
        );
        let credit_total =
            internals::amount(definition, row_to_cent(self.dialect, &row, "credit_total")?);
        let watermark: i64 = row
            .try_get("watermark")
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(Some(BalanceProjection {
            id,
            account: *account,
            point: BalanceCachePoint {
                balance,
                debit_total,
                credit_total,
                watermark,
            },
        }))
    }
}
