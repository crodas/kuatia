//! [`AssetStore`]: the asset registry, stored as JSON `TEXT` (ADR-0028).

use async_trait::async_trait;
use sqlx::Row;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use crate::SqlStore;
use crate::row::{deserialize_json, serialize_json};

#[async_trait]
impl AssetStore for SqlStore {
    async fn create_asset(&self, asset: Asset) -> Result<u64, StoreError> {
        // Pessimistic locking, same shape as create_book: lock any existing row
        // with `SELECT ... FOR UPDATE` inside the transaction, then insert with
        // `ON CONFLICT DO NOTHING` as the portable backstop.
        let lock = self.dialect.lock_clause();
        let data = serialize_json(&asset)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        let existing = sqlx::query(&format!("SELECT 1 FROM assets WHERE id = $1 LIMIT 1{lock}"))
            .bind(asset.id.0 as i32)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        if existing.is_some() {
            return Ok(0);
        }

        let res = sqlx::query(
            "INSERT INTO assets (id, code, data) VALUES ($1, $2, $3) ON CONFLICT (id) DO NOTHING",
        )
        .bind(asset.id.0 as i32)
        .bind(&asset.code)
        .bind(&data)
        .execute(&mut *tx)
        .await
        .map_err(|e| StoreError::Internal(e.to_string()))?;
        if res.rows_affected() == 0 {
            return Ok(0);
        }

        tx.commit()
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(1)
    }

    async fn get_asset(&self, id: &AssetId) -> Result<Asset, StoreError> {
        let row = sqlx::query("SELECT data FROM assets WHERE id = $1")
            .bind(id.0 as i32)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?
            .ok_or_else(|| StoreError::NotFound(format!("asset {id:?}")))?;
        let data: String = row
            .try_get("data")
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        deserialize_json(&data)
    }

    async fn get_asset_by_code(&self, code: &str) -> Result<Option<Asset>, StoreError> {
        let row = sqlx::query("SELECT data FROM assets WHERE code = $1")
            .bind(code)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let data: String = row
            .try_get("data")
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(Some(deserialize_json(&data)?))
    }

    async fn list_assets(&self) -> Result<Vec<Asset>, StoreError> {
        let rows = sqlx::query("SELECT data FROM assets")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        rows.iter()
            .map(|row| {
                let data: String = row
                    .try_get("data")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                deserialize_json(&data)
            })
            .collect()
    }
}
