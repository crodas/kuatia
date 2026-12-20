//! [`AssetStore`]: the asset registry, stored as JSON `TEXT` (ADR-0017).

use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::Row;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use crate::SqlStore;
use crate::posting::MAX_IDS_PER_QUERY;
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

    /// One statement per chunk, not one per id. A balance read needs the
    /// precision of every asset it reports in, so this sits inside that path.
    async fn get_assets(&self, ids: &[AssetId]) -> Result<Vec<Asset>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut found: HashMap<AssetId, Asset> = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(MAX_IDS_PER_QUERY) {
            let placeholders = (0..chunk.len())
                .map(|i| format!("${}", i + 1))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!("SELECT id, data FROM assets WHERE id IN ({placeholders})");
            let mut q = sqlx::query(&sql);
            for id in chunk {
                q = q.bind(id.0 as i32);
            }
            let rows = q
                .fetch_all(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            for row in &rows {
                let id: i32 = row
                    .try_get("id")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let data: String = row
                    .try_get("data")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                found.insert(AssetId::new(id as u32), deserialize_json(&data)?);
            }
        }
        // Answered in input order, with the same `NotFound` a per-id lookup
        // raised, so a repeated id is answered twice and an absent one fails
        // the whole read.
        ids.iter()
            .map(|id| {
                found
                    .get(id)
                    .cloned()
                    .ok_or_else(|| StoreError::NotFound(format!("asset {id:?}")))
            })
            .collect()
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
