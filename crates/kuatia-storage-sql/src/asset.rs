//! [`AssetStore`]: the asset registry, stored as JSON `TEXT` (ADR-0020).

use async_trait::async_trait;
use sqlx::Row;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use crate::SqlStore;
use crate::row::{deserialize_json, serialize_json};

#[async_trait]
impl AssetStore for SqlStore {
    /// Same single-statement shape as `create_book`: the `ON CONFLICT DO
    /// NOTHING` affected count decides the winner, and no probing read runs in
    /// front of it.
    async fn create_asset(&self, asset: Asset) -> Result<u64, StoreError> {
        let data = serialize_json(&asset)?;
        let res = sqlx::query(
            "INSERT INTO assets (id, code, data) VALUES ($1, $2, $3) ON CONFLICT (id) DO NOTHING",
        )
        .bind(asset.id.0 as i32)
        .bind(&asset.code)
        .bind(&data)
        .execute(&self.pool)
        .await
        .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(res.rows_affected())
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
