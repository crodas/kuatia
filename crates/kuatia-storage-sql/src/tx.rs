//! The SQL side of the atomic write boundary (ADR-0015): one `BEGIN..COMMIT`,
//! as the steps a commit runs inside it.
//!
//! Each step is one statement, or the few that one step needs. The sequence
//! that orders them lives in `kuatia_storage::tx` and is shared by every
//! backend, so nothing here holds a guard or decides anything. A rejected
//! commit drops the handle, and `sqlx` rolls the transaction back on drop.
//!
//! On Postgres the account-head reads take `FOR UPDATE` before the live-posting
//! writes. On SQLite the single write transaction serializes writers, and the
//! delete of the consumed rows is the double-spend backstop.

use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::{Row, Transaction};

use kuatia_storage::error::StoreError;
use kuatia_storage::events::{LedgerEvent, event_dedup_key};
use kuatia_storage::store::{CommitStore, TransferRecord};
use kuatia_storage::tx::{LedgerTx, SpentPosting};
use kuatia_types::internals;
use kuatia_types::internals::Cent;
use kuatia_types::{Account, AccountId, AssetId, Posting, PostingId, Receipt, TransferId};

use crate::SqlStore;
use crate::account::{HEAD_JOIN, head_predicate};
use crate::posting::{
    MAX_IDS_PER_QUERY, MAX_ROWS_PER_INSERT, id_predicate, live_balance_sql, live_balances_sql,
    posting_values, values_list,
};
use crate::row::{
    bind_money, deserialize_json, row_to_account, row_to_cent, serialize_json,
    transfer_id_from_hex, transfer_id_to_hex,
};

fn internal(e: impl std::fmt::Display) -> StoreError {
    StoreError::Internal(e.to_string())
}

/// Bind a chunk of posting ids onto a query as `(hex(transfer), idx)` pairs, in
/// the order [`id_predicate`] expects.
fn bind_ids<'q>(
    mut q: sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments<'q>>,
    ids: &[PostingId],
) -> sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments<'q>> {
    for id in ids {
        q = q
            .bind(transfer_id_to_hex(&id.transfer))
            .bind(id.index as i16);
    }
    q
}

/// One open transaction, plus the store it borrows its dialect and its id
/// generator from.
struct SqlTx<'a> {
    store: &'a SqlStore,
    tx: Transaction<'static, sqlx::Any>,
}

#[async_trait]
impl LedgerTx for SqlTx<'_> {
    async fn transfer_receipt(&mut self, id: &TransferId) -> Result<Option<Receipt>, StoreError> {
        let lock = self.store.dialect.lock_clause();
        let row = sqlx::query(&format!(
            "SELECT receipt FROM transfers WHERE id = $1{lock}"
        ))
        .bind(transfer_id_to_hex(id))
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(internal)?;
        match row {
            Some(row) => {
                let receipt_json: String = row.try_get("receipt").map_err(internal)?;
                Ok(Some(deserialize_json(&receipt_json)?))
            }
            None => Ok(None),
        }
    }

    async fn lock_account(&mut self, id: &AccountId) -> Result<Option<Account>, StoreError> {
        let lock = self.store.dialect.lock_clause();
        let row = sqlx::query(&format!(
            "{HEAD_JOIN} WHERE h.id = $1 AND h.subaccount = $2{lock}"
        ))
        .bind(id.id)
        .bind(id.sub)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(internal)?;
        match row {
            Some(row) => Ok(Some(row_to_account(&row)?)),
            None => Ok(None),
        }
    }

    /// The delete is the claim, so `RETURNING` names the rows it took in the
    /// same statement and no locking read runs in front of it. Its list can
    /// only name columns of the target table, which is why this reports a key
    /// and not a whole posting. The asset registry is not joinable here. One
    /// statement per chunk, ordered by id so the locks are taken ascending
    /// however the caller ordered `ids`. Two commits over the same accounts
    /// would otherwise be free to take them in opposite orders and deadlock.
    async fn lock_accounts(
        &mut self,
        ids: &[AccountId],
    ) -> Result<Vec<Option<Account>>, StoreError> {
        let lock = self.store.dialect.lock_clause();
        let mut sorted: Vec<AccountId> = ids.to_vec();
        sorted.sort();
        sorted.dedup();

        let mut found: HashMap<AccountId, Account> = HashMap::with_capacity(ids.len());
        for chunk in sorted.chunks(MAX_IDS_PER_QUERY) {
            let sql = format!(
                "{HEAD_JOIN} WHERE {} ORDER BY h.id, h.subaccount{lock}",
                head_predicate(chunk.len(), 1)
            );
            let mut q = sqlx::query(&sql);
            for id in chunk {
                q = q.bind(id.id).bind(id.sub);
            }
            let rows = q.fetch_all(&mut *self.tx).await.map_err(internal)?;
            for row in &rows {
                let account = row_to_account(row)?;
                found.insert(account.id, account);
            }
        }

        Ok(ids.iter().map(|id| found.get(id).cloned()).collect())
    }

    async fn spend_live(&mut self, ids: &[PostingId]) -> Result<Vec<SpentPosting>, StoreError> {
        let mut spent: Vec<SpentPosting> = Vec::with_capacity(ids.len());

        for chunk in ids.chunks(MAX_IDS_PER_QUERY) {
            let sql = format!(
                "DELETE FROM live_postings WHERE ({}) RETURNING transfer_id, idx, owner, subaccount, asset",
                id_predicate(chunk.len(), 1)
            );
            let rows = bind_ids(sqlx::query(&sql), chunk)
                .fetch_all(&mut *self.tx)
                .await
                .map_err(internal)?;
            for row in &rows {
                let transfer_id: String = row.try_get("transfer_id").map_err(internal)?;
                let idx: i16 = row.try_get("idx").map_err(internal)?;
                let owner: i64 = row.try_get("owner").map_err(internal)?;
                let subaccount: i64 = row.try_get("subaccount").map_err(internal)?;
                let asset: i32 = row.try_get("asset").map_err(internal)?;
                spent.push(SpentPosting {
                    id: PostingId {
                        transfer: transfer_id_from_hex(&transfer_id)?,
                        index: idx as u16,
                    },
                    owner: AccountId::with_sub(owner, subaccount),
                    asset: AssetId::new(asset as u32),
                });
            }
        }

        Ok(spent)
    }

    async fn create_postings(&mut self, postings: &[Posting]) -> Result<(), StoreError> {
        let dialect = self.store.dialect;
        for chunk in postings.chunks(MAX_ROWS_PER_INSERT) {
            for table in ["postings", "live_postings"] {
                let sql = format!(
                    "INSERT INTO {table} (transfer_id, idx, owner, subaccount, asset, value) VALUES {} ON CONFLICT (transfer_id, idx) DO NOTHING",
                    posting_values(chunk.len(), 1, dialect)
                );
                let mut q = sqlx::query(&sql);
                for p in chunk {
                    q = q
                        .bind(transfer_id_to_hex(&p.id.transfer))
                        .bind(p.id.index as i16)
                        .bind(p.owner.id)
                        .bind(p.owner.sub)
                        .bind(p.asset().0 as i32);
                    q = bind_money(q, dialect, internals::cent(&p.signed()));
                }
                q.execute(&mut *self.tx).await.map_err(internal)?;
            }
        }
        Ok(())
    }

    /// The database does the addition, in one row and not one row per posting,
    /// and it is exact either way. PostgreSQL sums arbitrary-precision
    /// `NUMERIC`, and SQLite folds with `i128::checked_add` and raises on
    /// overflow (ADR-0016).
    ///
    /// Deliberately unlocked. An aggregate cannot carry `FOR UPDATE` on
    /// PostgreSQL, and it does not need to: the sequence already holds the
    /// account-head lock that serializes this check.
    async fn live_balance(
        &mut self,
        account: &AccountId,
        asset: &AssetId,
    ) -> Result<Cent, StoreError> {
        let row = sqlx::query(&live_balance_sql(self.store.dialect))
            .bind(account.id)
            .bind(account.sub)
            .bind(asset.0 as i32)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(internal)?;
        row_to_cent(self.store.dialect, &row, "total")
    }

    /// The `transfer_accounts` rows copy the transfer's own `created_at`, so one
    /// index can answer "this account's transfers since T" (migration 016).
    /// One grouped aggregate for the whole set, with the same exactness as
    /// [`LedgerTx::live_balance`] and the same absent lock, for the same reason.
    async fn live_balances(
        &mut self,
        keys: &[(AccountId, AssetId)],
    ) -> Result<Vec<Cent>, StoreError> {
        let dialect = self.store.dialect;
        let mut found: HashMap<(AccountId, AssetId), Cent> = HashMap::with_capacity(keys.len());
        for chunk in keys.chunks(MAX_IDS_PER_QUERY) {
            let sql = live_balances_sql(dialect, chunk.len());
            let mut q = sqlx::query(&sql);
            for (account, asset) in chunk {
                q = q.bind(account.id).bind(account.sub).bind(asset.0 as i32);
            }
            let rows = q.fetch_all(&mut *self.tx).await.map_err(internal)?;
            for row in &rows {
                let owner: i64 = row.try_get("owner").map_err(internal)?;
                let subaccount: i64 = row.try_get("subaccount").map_err(internal)?;
                let asset: i32 = row.try_get("asset").map_err(internal)?;
                let total = row_to_cent(dialect, row, "total")?;
                found.insert(
                    (
                        AccountId::with_sub(owner, subaccount),
                        AssetId::new(asset as u32),
                    ),
                    total,
                );
            }
        }

        // A key with no live posting has no group, so it is zero rather than
        // missing, which is what the caller's bound is read against.
        Ok(keys
            .iter()
            .map(|key| found.get(key).copied().unwrap_or_default())
            .collect())
    }

    async fn record_transfer(
        &mut self,
        record: &TransferRecord,
        involved: &[AccountId],
    ) -> Result<(), StoreError> {
        let tid_hex = transfer_id_to_hex(&record.receipt.transfer_id);
        let transfer_json = serialize_json(&record.envelope)?;
        let receipt_json = serialize_json(&record.receipt)?;
        sqlx::query("INSERT INTO transfers (id, transfer, receipt, created_at, book, value_date, canonical_version) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (id) DO NOTHING")
            .bind(&tid_hex)
            .bind(&transfer_json)
            .bind(&receipt_json)
            .bind(record.created_at)
            .bind(record.envelope.book().0)
            .bind(record.envelope.value_date().map(|d| d.days()))
            .bind(record.canonical_version.map(i16::from))
            .execute(&mut *self.tx)
            .await
            .map_err(internal)?;
        for chunk in involved.chunks(MAX_ROWS_PER_INSERT) {
            let sql = format!(
                "INSERT INTO transfer_accounts (transfer_id, account_id, subaccount, created_at) VALUES {} ON CONFLICT (transfer_id, account_id, subaccount) DO NOTHING",
                values_list(chunk.len(), 4, 1)
            );
            let mut q = sqlx::query(&sql);
            for account in chunk {
                q = q
                    .bind(&tid_hex)
                    .bind(account.id)
                    .bind(account.sub)
                    .bind(record.created_at);
            }
            q.execute(&mut *self.tx).await.map_err(internal)?;
        }
        Ok(())
    }

    async fn append_account_version(&mut self, next: &Account) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO accounts (id, subaccount, version, flags, book, metadata) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (id, subaccount, version) DO NOTHING",
        )
        .bind(next.id.id)
        .bind(next.id.sub)
        .bind(next.version as i64)
        .bind(next.flags.bits() as i32)
        .bind(next.book.0)
        .bind(serialize_json(&next.metadata)?)
        .execute(&mut *self.tx)
        .await
        .map_err(internal)?;

        sqlx::query("DELETE FROM account_head WHERE id = $1 AND subaccount = $2")
            .bind(next.id.id)
            .bind(next.id.sub)
            .execute(&mut *self.tx)
            .await
            .map_err(internal)?;
        sqlx::query("INSERT INTO account_head (id, subaccount, version) VALUES ($1, $2, $3)")
            .bind(next.id.id)
            .bind(next.id.sub)
            .bind(next.version as i64)
            .execute(&mut *self.tx)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn append_event(&mut self, event: &LedgerEvent) -> Result<(), StoreError> {
        let kind_str = serde_json::to_string(&event.kind).map_err(internal)?;
        let data = serialize_json(event)?;
        let seq = self.store.autoid.next();
        match event_dedup_key(&event.kind) {
            Some(dedup_key) => {
                sqlx::query("INSERT INTO events (seq, timestamp, kind, data, dedup_key) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (dedup_key) DO NOTHING")
                    .bind(seq)
                    .bind(event.timestamp)
                    .bind(&kind_str)
                    .bind(&data)
                    .bind(&dedup_key)
                    .execute(&mut *self.tx)
                    .await
                    .map_err(internal)?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO events (seq, timestamp, kind, data) VALUES ($1, $2, $3, $4)",
                )
                .bind(seq)
                .bind(event.timestamp)
                .bind(&kind_str)
                .bind(&data)
                .execute(&mut *self.tx)
                .await
                .map_err(internal)?;
            }
        }
        Ok(())
    }

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await.map_err(internal)
    }
}

#[async_trait]
impl CommitStore for SqlStore {
    async fn begin(&self) -> Result<Box<dyn LedgerTx + '_>, StoreError> {
        let tx = self.pool.begin().await.map_err(internal)?;
        Ok(Box::new(SqlTx { store: self, tx }))
    }
}
