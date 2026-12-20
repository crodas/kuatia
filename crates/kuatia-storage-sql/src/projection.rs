//! [`BalanceProjectionStore`]: append-only balance cache points (ADR-0011).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use sqlx::Row;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use kuatia_types::internals;

use crate::SqlStore;
use crate::posting::MAX_IDS_PER_QUERY;
use crate::row::{bind_amount, bind_magnitude, row_to_amount, row_to_asset, row_to_cent};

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
             (id, account, subaccount, asset, balance_magnitude, balance_direction, \
              debit_total, credit_total, watermark) \
             VALUES ($1, $2, $3, $4, {}, $6, {}, {}, $9)",
            self.dialect.money_bind(5),
            self.dialect.money_bind(7),
            self.dialect.money_bind(8)
        );
        let q = sqlx::query(&sql)
            .bind(id)
            .bind(account.id)
            .bind(account.sub)
            .bind(asset.0 as i32);
        // All three money columns here hold a magnitude, and only the balance
        // has a direction column beside it. A turnover needs none, because its
        // own column name carries the direction and a turnover never falls. So
        // the choice of binder is what says which kind a column is, and the
        // `CHECK` on each magnitude catches a debit written into one of them.
        let q = bind_amount(q, self.dialect, &point.balance);
        let q = bind_magnitude(q, self.dialect, internals::magnitude(&point.debit_total));
        bind_magnitude(q, self.dialect, internals::magnitude(&point.credit_total))
            .bind(point.watermark)
            .execute(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        Ok(())
    }

    /// One statement per chunk of keys, not one per key.
    ///
    /// The singular form could take the closest point with `ORDER BY ... LIMIT
    /// 1`. A set needs the closest point *per key*, so the row number is
    /// partitioned by the key and filtered to the first of each. Both backends
    /// have window functions, and `idx_balance_projection_closest` is ordered
    /// to match the partition, so this reads the index and not the table.
    ///
    /// Joined to the registry for the same reason a posting read is: the cache
    /// point holds an amount, and an amount holds its asset.
    async fn get_closest_balance_projections(
        &self,
        keys: &[(AccountId, AssetId)],
        as_of: i64,
    ) -> Result<Vec<Option<BalanceProjection>>, StoreError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut found: HashMap<(AccountId, AssetId), BalanceProjection> =
            HashMap::with_capacity(keys.len());

        for chunk in keys.chunks(MAX_IDS_PER_QUERY) {
            let predicate = (0..chunk.len())
                .map(|i| {
                    let p = (i as u32) * 3 + 1;
                    format!(
                        "(bp.account = ${} AND bp.subaccount = ${} AND bp.asset = ${})",
                        p,
                        p + 1,
                        p + 2
                    )
                })
                .collect::<Vec<_>>()
                .join(" OR ");
            let as_of_param = (chunk.len() as u32) * 3 + 1;
            let sql = format!(
                "SELECT id, asset_def, balance_magnitude, balance_direction, debit_total, credit_total, watermark,                         account, subaccount, asset                  FROM (SELECT bp.id, assets.data AS asset_def, {}, bp.balance_direction, {}, {}, bp.watermark,                               bp.account, bp.subaccount, bp.asset,                               ROW_NUMBER() OVER (PARTITION BY bp.account, bp.subaccount, bp.asset                                                  ORDER BY bp.watermark DESC, bp.id DESC) AS rn                        FROM balance_projection bp                        LEFT JOIN assets ON assets.id = bp.asset                        WHERE ({predicate}) AND bp.watermark <= ${as_of_param}) ranked                  WHERE rn = 1",
                self.dialect.money_read("balance_magnitude"),
                self.dialect.money_read("debit_total"),
                self.dialect.money_read("credit_total")
            );
            let mut q = sqlx::query(&sql);
            for (account, asset) in chunk {
                q = q.bind(account.id).bind(account.sub).bind(asset.0 as i32);
            }
            let rows = q
                .bind(as_of)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;

            for row in &rows {
                let id: i64 = row
                    .try_get("id")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let account: i64 = row
                    .try_get("account")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let subaccount: i64 = row
                    .try_get("subaccount")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let asset: i32 = row
                    .try_get("asset")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let watermark: i64 = row
                    .try_get("watermark")
                    .map_err(|e| StoreError::Internal(e.to_string()))?;
                let definition = row_to_asset(row)?;
                // The mirror of the write above: the balance takes the
                // direction of its own column, and each turnover takes the
                // direction its column name states.
                let balance = row_to_amount(
                    self.dialect,
                    row,
                    Arc::clone(&definition),
                    "balance_magnitude",
                    "balance_direction",
                )?;
                let debit_total = internals::directed(
                    Arc::clone(&definition),
                    Direction::Debit,
                    row_to_cent(self.dialect, row, "debit_total")?,
                );
                let credit_total = internals::directed(
                    definition,
                    Direction::Credit,
                    row_to_cent(self.dialect, row, "credit_total")?,
                );
                let owner = AccountId::with_sub(account, subaccount);
                found.insert(
                    (owner, AssetId::new(asset as u32)),
                    BalanceProjection {
                        id,
                        account: owner,
                        point: BalanceCachePoint {
                            balance,
                            debit_total,
                            credit_total,
                            watermark,
                        },
                    },
                );
            }
        }

        // Answered in input order, with a hole where a key has no point at all.
        Ok(keys.iter().map(|key| found.get(key).cloned()).collect())
    }
}
