//! Error types for storage implementations.

use std::error::Error;
use std::fmt;

/// Errors produced by [`Store`](crate::store::Store) implementations.
///
/// The store is a dumb instruction follower: writes report affected-row counts,
/// not semantic verdicts, so there are no "posting not active"/"reservation
/// mismatch"/"cas conflict"/"already exists"/"version conflict" variants — every
/// caller derives those from counts. The only outcomes a write can report are a
/// count and an I/O fault. [`Misconfigured`](Self::Misconfigured) is not a write
/// outcome at all: it reports that the backend was never set up correctly, which
/// no amount of retrying will fix.
#[derive(Debug, Clone)]
pub enum StoreError {
    /// The requested entity was not found.
    NotFound(String),
    /// Catch-all for unexpected internal errors.
    Internal(String),
    /// The backend is missing setup the store requires, such as the SQLite
    /// functions that must be installed before any connection is opened.
    Misconfigured(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Internal(msg) => write!(f, "internal error: {msg}"),
            Self::Misconfigured(msg) => write!(f, "misconfigured: {msg}"),
        }
    }
}

impl Error for StoreError {}
