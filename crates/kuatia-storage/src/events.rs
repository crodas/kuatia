//! The ledger event types and the storage trait for them.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use kuatia_types::{AccountId, TransferId};

use crate::error::StoreError;

/// The kind of a ledger event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LedgerEventKind {
    /// A transfer was committed.
    TransferCommitted {
        /// The content-addressed id of the committed transfer.
        transfer_id: TransferId,
    },
    /// An account was created.
    AccountCreated {
        /// The id of the created account.
        account_id: AccountId,
    },
    /// An account was frozen.
    AccountFrozen {
        /// The id of the frozen account.
        account_id: AccountId,
        /// The account version this transition produced. Pins the event to one
        /// version bump so a recovered transition re-appends idempotently.
        #[serde(default)]
        version: u64,
    },
    /// An account was unfrozen.
    AccountUnfrozen {
        /// The id of the unfrozen account.
        account_id: AccountId,
        /// The account version this transition produced. Pins the event to one
        /// version bump so a recovered transition re-appends idempotently.
        #[serde(default)]
        version: u64,
    },
    /// An account was closed.
    AccountClosed {
        /// The id of the closed account.
        account_id: AccountId,
        /// The account version this transition produced. Pins the event to one
        /// version bump so a recovered transition re-appends idempotently.
        #[serde(default)]
        version: u64,
    },
    /// The metadata of an account changed.
    AccountMetadataChanged {
        /// The id of the account whose metadata changed.
        account_id: AccountId,
        /// The account version this transition produced. Pins the event to one
        /// version bump so a recovered transition re-appends idempotently.
        #[serde(default)]
        version: u64,
    },
}

/// A ledger event with a sequence number and timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEvent {
    /// Monotonic sequence number (assigned by the store).
    pub seq: u64,
    /// Unix milliseconds when the event was created.
    pub timestamp: i64,
    /// The event payload.
    pub kind: LedgerEventKind,
}

/// The idempotency key for an event, if it has a natural one. A replayable
/// event, which crash recovery appends again, carries a key. So a second append
/// collapses onto the row that is already there, and inserts no duplicate.
///
/// - A committed transfer keys on its content-addressed id (hex).
/// - An account *transition* (freeze/unfreeze/close, or a metadata change) keys
///   on the `(account, version)` it records. One transition owns a version, so
///   the pair stays a stable identity that recovery reproduces word for word
///   even though the key does not name the kind.
/// - `AccountCreated` has no version-transition identity and is not re-driven,
///   so it returns `None` and can recur.
///
/// A key is a string, so both identities share the single `dedup_key` column of
/// the store. The transfer form is the same lowercase hex the column already
/// holds, so the sense of a stored row does not change.
pub fn event_dedup_key(kind: &LedgerEventKind) -> Option<String> {
    match kind {
        LedgerEventKind::TransferCommitted { transfer_id } => Some(hex(&transfer_id.0)),
        LedgerEventKind::AccountFrozen {
            account_id,
            version,
        }
        | LedgerEventKind::AccountUnfrozen {
            account_id,
            version,
        }
        | LedgerEventKind::AccountClosed {
            account_id,
            version,
        }
        | LedgerEventKind::AccountMetadataChanged {
            account_id,
            version,
        } => Some(format!(
            "acct:{}:{}:{}",
            account_id.id, account_id.sub, version
        )),
        LedgerEventKind::AccountCreated { .. } => None,
    }
}

/// Lower-case hex, to match the `dedup_key` encoding of the SQL backend for a
/// transfer event. So the key a recovered append produces equals the stored
/// one.
fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Persistent event log for ledger events.
#[async_trait]
pub trait EventStore: Send + Sync {
    /// Append an event and return its sequence number. Idempotent on the
    /// [`event_dedup_key`] of the event. An append of an event whose key is
    /// already there inserts no duplicate, and returns the seq that is already
    /// there. The `seq` field on the input is ignored, because the store
    /// assigns it.
    async fn append_event(&self, event: &LedgerEvent) -> Result<u64, StoreError>;

    /// Return events with sequence numbers greater than `after_seq`, up to
    /// `limit`.
    async fn get_events_since(
        &self,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<LedgerEvent>, StoreError>;
}
