//! Whether an envelope is the reversal of another entry.

use kuatia_types::{Envelope, Metadata, REVERSAL_KEY};

/// True when this envelope undoes another entry rather than moving value of its
/// own.
///
/// A turnover needs it. A reversal re-creates a leg the original consumed, and
/// it names no payer for it, which is the shape of a minted leg. A mint records
/// no flow and a reversal records flow on both sides, so nothing but this
/// marker tells them apart.
pub fn is_reversal(envelope: &Envelope) -> bool {
    envelope.metadata().contains_key(REVERSAL_KEY)
}

/// The metadata that marks a reversal, merged into the metadata the original
/// carried.
///
/// The original's metadata travels with the reversal, so the reference and
/// anything a caller attached are still readable on the entry that undoes it.
pub fn reversal_metadata(original: &Metadata) -> Metadata {
    let mut map = original.clone();
    map.insert(REVERSAL_KEY.to_string(), Vec::new());
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::EnvelopeBuilder;

    #[test]
    fn only_a_marked_envelope_is_a_reversal() {
        assert!(!is_reversal(&Envelope::default()));
        let marked = EnvelopeBuilder::new()
            .metadata(reversal_metadata(&Metadata::new()))
            .build();
        assert!(is_reversal(&marked));
    }

    /// The marker joins what the original carried rather than replacing it, so
    /// the reference of the entry being undone survives on the reversal.
    #[test]
    fn the_marker_keeps_the_metadata_of_the_original() {
        let mut original = Metadata::new();
        original.insert("reference".to_string(), b"order-1".to_vec());
        let marked = reversal_metadata(&original);
        assert_eq!(
            marked.get("reference").map(Vec::as_slice),
            Some(&b"order-1"[..])
        );
        assert!(marked.contains_key(REVERSAL_KEY));
    }
}
