//! Kuatia: async ledger resource built on top of [`kuatia_core`].
//!
//! This crate adds IO to the pure decision logic: the [`Store`](kuatia_storage::store::Store)
//! trait abstracts storage, and the [`Ledger`](crate::ledger::Ledger) struct resolves a
//! transfer and hands it to the store as one atomic commit (ADR-0023) behind an
//! async API.
//!
//! It is the only crate an application names in `Cargo.toml`: the whole chain
//! is re-exported here, the SQL backend as [`sql`] behind the `sqlite` or
//! `postgres` feature. The other crates stay published for custom development,
//! such as a hand-written [`Store`](kuatia_storage::store::Store) or an
//! embedding of the pure core on its own.

pub mod error;
pub mod inflight;
pub mod ledger;
pub mod workflow;

pub use kuatia_storage::{error as store_error, mem_store, store, store_tests};

pub use kuatia_core;
pub use kuatia_storage;
#[cfg(feature = "sql")]
pub use kuatia_storage_sql as sql;
pub use kuatia_types;

pub mod prelude;
