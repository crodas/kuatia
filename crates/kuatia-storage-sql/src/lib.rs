//! SQL-backed Store implementation for SQLite and PostgreSQL.
//!
//! Uses `sqlx::Any` for database-agnostic queries. Enable features `sqlite` or
//! `postgres` to select the backend.
//!
//! ```text
//! let store = SqlStore::connect("sqlite::memory:").await?;
//! ```
//!
//! [`SqlStore::connect`] owns the driver install, the pool and the migration. A
//! caller that needs its own pool uses [`SqlStore::new`] instead. Then
//! [`install_drivers`] replaces `sqlx::any::install_default_drivers`, and it
//! has to run before the pool connects. See its docs for why.
//!
//! The [`Store`](kuatia_storage::store::Store) sub-traits are each implemented
//! in their own module (`account`, `posting`, `transfer`, `commit`, `event`,
//! `book`, `projection`). Shared row mappers and codecs live in `row`, and the
//! schema migrations in `migrate`. The SQLite/PostgreSQL divergence sits behind
//! the `Dialect` seam in `dialect`, and the SQLite money functions in
//! `sqlite_ext`.

use sqlx::any::AnyPoolOptions;
use sqlx::{Any, Pool};

use kuatia_storage::error::StoreError;
use kuatia_types::autoid::AutoId;

use crate::dialect::Dialect;

mod account;
mod asset;
mod book;
mod dialect;
mod event;
mod migrate;
mod posting;
mod projection;
mod row;
#[cfg(feature = "sqlite")]
mod sqlite_ext;
mod transfer;
mod tx;

/// Install the `sqlx::Any` drivers and, when the `sqlite` feature is on, the
/// SQLite money functions.
///
/// Call this instead of [`sqlx::any::install_default_drivers`], and call it
/// **before** any pool connects. The SQLite functions are registered as an
/// auto-extension, so a connection opened earlier does not have them. Every
/// statement that names one then fails to prepare.
pub fn install_drivers() -> Result<(), StoreError> {
    sqlx::any::install_default_drivers();
    install_sqlite_extensions()
}

/// Install just the SQLite money functions, for callers that install the
/// `sqlx::Any` drivers themselves. Idempotent; a no-op with no `sqlite`
/// feature. See [`install_drivers`] for the requirement on order.
pub fn install_sqlite_extensions() -> Result<(), StoreError> {
    #[cfg(feature = "sqlite")]
    {
        sqlite_ext::install()?;
    }
    Ok(())
}

/// SQL-backed [`Store`](kuatia_storage::store::Store) implementation.
pub struct SqlStore {
    pub(crate) pool: Pool<Any>,
    pub(crate) autoid: AutoId,
    /// Which backend this store talks to; resolved once at construction.
    pub(crate) dialect: Dialect,
}

impl SqlStore {
    /// Create a new SQL store around a connection pool the caller already has.
    /// The backend dialect comes from the connection URL of the pool, so no
    /// query is issued here. Call [`migrate`](Self::migrate) next to apply the
    /// schema.
    pub fn new(pool: Pool<Any>) -> Self {
        let dialect = Dialect::from_pool(&pool);
        Self {
            pool,
            autoid: AutoId::new(),
            dialect,
        }
    }

    /// Open the ledger database at `db_url` and apply the schema. The URL
    /// scheme selects the backend (`sqlite::memory:`, `sqlite://kuatia.db`,
    /// `postgres://user:pass@host/db`).
    ///
    /// The pool is capped at a single connection because `sqlite::memory:`
    /// gives each connection its own separate database. A wider pool would
    /// split the ledger into one copy per connection. Build the pool yourself
    /// and pass it to [`new`](Self::new) to size it for a file or Postgres
    /// backend.
    pub async fn connect(db_url: &str) -> Result<Self, StoreError> {
        install_drivers()?;
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect(&sqlite_creatable(db_url))
            .await
            .map_err(|e| StoreError::Internal(format!("connect to {db_url}: {e}")))?;
        let store = Self::new(pool);
        store.migrate().await?;
        Ok(store)
    }
}

/// A SQLite backend creates an absent file only when the URL asks for it. So
/// add `mode=rwc` to a file-backed `sqlite:` URL that does not already set a
/// mode. In-memory and non-SQLite URLs pass through unchanged.
fn sqlite_creatable(db_url: &str) -> String {
    if !db_url.starts_with("sqlite:") || db_url.contains(":memory:") || db_url.contains("mode=") {
        return db_url.to_string();
    }
    let sep = if db_url.contains('?') { '&' } else { '?' };
    format!("{db_url}{sep}mode=rwc")
}
