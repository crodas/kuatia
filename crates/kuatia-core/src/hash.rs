//! Content addresses and tamper-evidence for the ledger.
//!
//! Every transfer gets a content-addressed [`TransferId`] (double-SHA256 of its
//! canonical serialization), which serves as both the idempotency key and the
//! tamper-evidence artifact.

use sha2::{Digest, Sha256};

use kuatia_types::{Account, AccountSnapshotId, Envelope, ToBytes, TransferId};

// ---------------------------------------------------------------------------
// Double-SHA256
// ---------------------------------------------------------------------------

/// Double-SHA256: the standard hash used throughout the ledger. Prevents
/// length-extension attacks.
pub fn double_sha256(data: &[u8]) -> [u8; 32] {
    let first = Sha256::digest(data);
    let second = Sha256::digest(first);
    let mut out = [0u8; 32];
    out.copy_from_slice(&second);
    out
}

// ---------------------------------------------------------------------------
// Transfer hashing
// ---------------------------------------------------------------------------

/// Deterministic binary serialization of an envelope.
pub fn canonical_bytes(envelope: &Envelope) -> Vec<u8> {
    envelope.to_bytes()
}

/// Double-SHA256 content hash. Returns a [`TransferId`].
pub fn content_hash(data: &[u8]) -> TransferId {
    TransferId(double_sha256(data))
}

/// Convenience: `envelope.to_bytes()` → double-SHA256 → [`TransferId`].
pub fn envelope_id(envelope: &Envelope) -> TransferId {
    content_hash(&envelope.to_bytes())
}

// ---------------------------------------------------------------------------
// Account hashing
// ---------------------------------------------------------------------------

/// Deterministic binary serialization of an account snapshot.
pub fn account_canonical_bytes(account: &Account) -> Vec<u8> {
    account.to_bytes()
}

/// Double-SHA256 of an account's canonical bytes.
pub fn account_hash(account: &Account) -> [u8; 32] {
    double_sha256(&account.to_bytes())
}

/// Compute the [`AccountSnapshotId`] for an account's current state.
pub fn account_snapshot_id(account: &Account) -> AccountSnapshotId {
    AccountSnapshotId {
        account: account.id,
        snapshot_id: account_hash(account),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::*;

    fn sample_envelope() -> Envelope {
        EnvelopeBuilder::new()
            .creates(vec![NewPosting {
                owner: AccountId::new(1),
                amount: Amount::try_from((
                    100,
                    std::sync::Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2)),
                ))
                .expect("a non-negative test amount"),
                payer: None,
            }])
            .build()
    }

    /// A frozen vector. A change to how an envelope is built or stored shows up
    /// here. It does not silently give every transfer in a database a new id.
    /// Only a deliberate `CANONICAL_VERSION` bump can move it.
    #[test]
    fn content_hash_matches_its_golden_vector() {
        assert_eq!(
            format!("{:?}", envelope_id(&sample_envelope())),
            "TransferId(b0f1199b6039ce9d114ee5e9335508a85b16f60d51a3a9f0567e0d978b0655df)"
        );
    }

    #[test]
    fn content_hash_deterministic() {
        let t = sample_envelope();
        let id1 = envelope_id(&t);
        let id2 = envelope_id(&t);
        assert_eq!(id1, id2);
    }

    #[test]
    fn different_envelopes_different_hashes() {
        let t1 = sample_envelope();
        let mut t2 = sample_envelope();
        t2.creates[0].amount =
            Amount::try_from((200, std::sync::Arc::clone(t2.creates[0].amount.asset())))
                .expect("a non-negative test amount");
        assert_ne!(envelope_id(&t1), envelope_id(&t2));
    }

    #[test]
    fn payer_does_not_affect_transfer_id() {
        // payer is provenance, not identity: two envelopes differing only in
        // payer must share an TransferId, and thus one idempotency key.
        let a = sample_envelope();
        let mut b = sample_envelope();
        b.creates[0].payer = Some(AccountId::new(9));
        assert_eq!(envelope_id(&a), envelope_id(&b));
    }

    #[test]
    fn to_bytes_sha256_consistency() {
        let t = sample_envelope();
        assert_eq!(double_sha256(&t.to_bytes()), envelope_id(&t).0);
    }
}
