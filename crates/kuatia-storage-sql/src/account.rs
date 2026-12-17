//! [`AccountStore`]: append-only account versions with a head pointer.

use async_trait::async_trait;

use kuatia_storage::error::StoreError;
use kuatia_storage::store::*;
use kuatia_types::*;

use std::collections::HashMap;

use crate::SqlStore;
use crate::posting::MAX_IDS_PER_QUERY;
use crate::row::{row_to_account, serialize_json};

/// The head join every current-version read goes through. The head names the
/// current version, so this is one indexed lookup into the immutable history and
/// never a scan of the version chain.
pub(crate) const HEAD_JOIN: &str = "SELECT a.* FROM accounts a \
     JOIN account_head h \
     ON h.id = a.id AND h.subaccount = a.subaccount AND h.version = a.version";

/// Build a portable predicate for a set of account ids, qualified for the head
/// alias of [`HEAD_JOIN`]: `(h.id = $s AND h.subaccount = $s+1) OR ...` from
/// `$start` on. Row-value `IN ((a, b), ...)` is not portable across SQLite and
/// PostgreSQL; an `OR` of equality pairs is. The caller binds each id as
/// `(id, sub)`, in order.
pub(crate) fn head_predicate(count: usize, start: u32) -> String {
    (0..count)
        .map(|i| {
            let p = start + (i as u32) * 2;
            format!("(h.id = ${} AND h.subaccount = ${})", p, p + 1)
        })
        .collect::<Vec<_>>()
        .join(" OR ")
}

#[async_trait]
impl AccountStore for SqlStore {
    async fn get_account(&self, id: &AccountId) -> Result<Account, StoreError> {
        let row = sqlx::query(&format!(
            "{HEAD_JOIN} WHERE h.id = $1 AND h.subaccount = $2"
        ))
        .bind(id.id)
        .bind(id.sub)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| StoreError::Internal(e.to_string()))?
        .ok_or_else(|| StoreError::NotFound(format!("account {id:?}")))?;
        row_to_account(&row)
    }

    /// One statement per chunk, not one per id, because the commit path loads
    /// every account a transfer names through here.
    async fn get_accounts(&self, ids: &[AccountId]) -> Result<Vec<Account>, StoreError> {
        let mut found: HashMap<AccountId, Account> = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(MAX_IDS_PER_QUERY) {
            let sql = format!("{HEAD_JOIN} WHERE {}", head_predicate(chunk.len(), 1));
            let mut q = sqlx::query(&sql);
            for id in chunk {
                q = q.bind(id.id).bind(id.sub);
            }
            let rows = q
                .fetch_all(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            for row in &rows {
                let account = row_to_account(row)?;
                found.insert(account.id, account);
            }
        }

        // Return in input order, with the same `NotFound` the per-id lookup
        // raises, named after the id that is missing.
        let mut result = Vec::with_capacity(ids.len());
        for id in ids {
            let account = found
                .get(id)
                .ok_or_else(|| StoreError::NotFound(format!("account {id:?}")))?;
            result.push(account.clone());
        }
        Ok(result)
    }

    /// The `account_head` insert is the whole decision. Its `ON CONFLICT DO
    /// NOTHING` affected count names the winner, portably, where SQLite has no
    /// `FOR UPDATE`. A probing read would lock nothing on PostgreSQL either,
    /// because the row is absent in the case this races on.
    ///
    /// The version row goes in first, so a loser must not leave it behind. The
    /// early return drops the handle, and that rolls it back.
    async fn create_account(&self, account: Account) -> Result<u64, StoreError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        sqlx::query(
            "INSERT INTO accounts (id, subaccount, version, flags, book, metadata) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (id, subaccount, version) DO NOTHING"
        )
            .bind(account.id.id)
            .bind(account.id.sub)
            .bind(account.version as i64)
            .bind(account.flags.bits() as i32)
            .bind(account.book.0)
            .bind(serialize_json(&account.metadata)?)
            .execute(&mut *tx)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        let res = sqlx::query(
            "INSERT INTO account_head (id, subaccount, version) VALUES ($1, $2, $3) ON CONFLICT (id, subaccount) DO NOTHING",
        )
        .bind(account.id.id)
        .bind(account.id.sub)
        .bind(account.version as i64)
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

    async fn get_account_history(&self, id: &AccountId) -> Result<Vec<Account>, StoreError> {
        let rows = sqlx::query(
            "SELECT * FROM accounts WHERE id = $1 AND subaccount = $2 ORDER BY version ASC",
        )
        .bind(id.id)
        .bind(id.sub)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| StoreError::Internal(e.to_string()))?;
        if rows.is_empty() {
            return Err(StoreError::NotFound(format!("account {id:?}")));
        }
        rows.iter().map(row_to_account).collect()
    }

    async fn list_accounts(&self) -> Result<Vec<Account>, StoreError> {
        let rows = sqlx::query(HEAD_JOIN)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;
        rows.iter().map(row_to_account).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::head_predicate;

    #[test]
    fn head_predicate_pairs_id_and_subaccount() {
        assert_eq!(head_predicate(1, 1), "(h.id = $1 AND h.subaccount = $2)");
        assert_eq!(
            head_predicate(2, 1),
            "(h.id = $1 AND h.subaccount = $2) OR (h.id = $3 AND h.subaccount = $4)"
        );
    }
}
