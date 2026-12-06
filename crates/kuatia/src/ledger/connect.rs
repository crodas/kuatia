//! How to open a ledger on the SQL backend, and name neither `sqlx` nor the
//! storage crate: see [`Ledger::connect`].

use kuatia_storage_sql::SqlStore;

use crate::error::LedgerError;
use crate::ledger::Ledger;

impl Ledger {
    /// Open the ledger database at `db_url`, apply the schema, and wrap it.
    ///
    /// The URL scheme selects the backend (`sqlite::memory:`,
    /// `sqlite://kuatia.db`, `postgres://user:pass@host/db`). The pool size and
    /// the SQLite driver setup belong to [`SqlStore::connect`]. Build the store
    /// yourself and pass it to [`new`](Ledger::new) to choose them.
    pub async fn connect(db_url: &str) -> Result<Self, LedgerError> {
        Ok(Self::new(SqlStore::connect(db_url).await?))
    }
}
