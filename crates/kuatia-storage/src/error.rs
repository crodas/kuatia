//! Error types for storage implementations.

use std::error::Error;
use std::fmt;

/// Errors produced by [`Store`](crate::store::Store) implementations.
///
/// A `StoreError` is an I/O fault, and never a domain verdict. A commit reports
/// a refusal as a typed [`CommitRejection`](crate::store::CommitRejection), and
/// a write that returns a count reports a count. So there is no "already
/// exists" or "version conflict" variant for a caller to match on here.
///
/// [`Misconfigured`](Self::Misconfigured) is not a write outcome at all. It
/// reports that the backend was never set up correctly, and no retry fixes
/// that.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum StoreError {
    /// The entity the caller asked for was not found.
    NotFound(String),
    /// Catch-all for unexpected internal errors.
    Internal(String),
    /// The backend lacks setup the store needs, such as the SQLite functions
    /// that must be installed before any connection is opened.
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
