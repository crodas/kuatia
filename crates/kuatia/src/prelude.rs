//! The common imports an application needs to build on the ledger.
//!
//! `use kuatia::prelude::*;` brings the domain types and the intent builders
//! from [`kuatia_core`] into scope. It also brings the [`Ledger`] resource, the
//! [`Store`] trait, the [`InMemoryStore`] and, with the `sql` feature, the
//! [`SqlStore`]. Reach for [`kuatia_core`] or [`crate::sql`] when you need a
//! type the prelude does not surface.
//!
//! The query and the paging types are here because the methods that take them
//! are on [`Ledger`]. A caller that pages a query would otherwise be the one
//! caller that needs a second import path.

pub use kuatia_core::*;

pub use crate::error::LedgerError;
pub use crate::inflight::{
    Authorization, InflightLeg, InflightLegStatus, InflightState, InflightStatus,
};
pub use crate::ledger::Ledger;
pub use kuatia_storage::events::{LedgerEvent, LedgerEventKind};
pub use kuatia_storage::mem_store::InMemoryStore;
pub use kuatia_storage::store::{Page, PostingQuery, Store, TransferQuery, TransferRecord};
#[cfg(feature = "sql")]
pub use kuatia_storage_sql::SqlStore;
