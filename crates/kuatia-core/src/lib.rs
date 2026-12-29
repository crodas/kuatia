//! Pure, sans-IO decision logic for the ledger.
//!
//! This crate contains no IO, no async runtime, and near-zero dependencies. So
//! the auditable heart of the ledger can be tested with golden vectors,
//! replayed deterministically, and embedded anywhere.

pub mod allocate;
pub mod batch;
pub mod compaction;
pub mod conservation;
pub mod hash;
pub mod posting_resolution;
pub mod reversal;
pub mod totals;
pub mod validate;
pub mod verify;

pub use kuatia_types::*;

pub use allocate::{AllocateError, allocate};
pub use batch::{BatchOverlay, BatchOverlayError};
pub use compaction::{is_compaction, plan_compaction};
pub use conservation::{ConservationBreak, ConservationError};
pub use hash::{
    account_canonical_bytes, account_hash, account_snapshot_id, canonical_bytes, content_hash,
    double_sha256, envelope_id,
};
pub use posting_resolution::{
    InsufficientFunds, Leg, MovementDraft, ResolveError, ResolveInput, draft_movements,
    resolve_envelope, side_to_consume,
};
pub use reversal::{is_reversal, reversal_metadata};
pub use totals::{Totals, account_deltas, gross_totals};
pub use validate::{
    ConservationViolation, Plan, PlanInput, RequiredState, ValidationError, required_state,
    validate_and_plan,
};
pub use verify::{RecordFault, check_conservation, check_id};
