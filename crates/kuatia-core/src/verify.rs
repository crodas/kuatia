//! The pure checks of the audit walk: does one stored record still prove what
//! it claimed when it was written.
//!
//! The ledger's claim is that it is auditable by construction. Nothing checked
//! that claim, so these two functions are what a walk applies to each record it
//! reads (ADR-0038). Both are pure, so a test reaches every branch with no
//! store at all, and a caller can run them over bytes it recovered from a
//! backup.
//!
//! The conservation check here is the same arithmetic `validate_and_plan` runs
//! before a commit, reduced to the one question an audit asks. Validation needs
//! accounts, balances and a book policy to answer everything else; an audit of a
//! record that already committed needs the envelope and the postings it
//! consumed, and nothing more.

use std::collections::HashMap;

use kuatia_types::{Amount, AssetId, CANONICAL_VERSION, Envelope, Posting, PostingId, TransferId};

use crate::hash::envelope_id;

/// Why a stored record does not prove what it claimed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecordFault {
    /// The envelope does not conserve value in this asset. Value was created or
    /// destroyed, which is the one thing the ledger exists to prevent.
    ConservationViolation {
        /// The asset whose two sides disagree.
        asset: AssetId,
        /// The signed sum of the consumed legs.
        consumed: i128,
        /// The signed sum of the created legs.
        created: i128,
    },
    /// The id recomputed from the stored bytes is not the id stored beside
    /// them, so the record was edited after it was written.
    IdMismatch {
        /// The id the row carries.
        stored: TransferId,
        /// The id the stored bytes hash to.
        recomputed: TransferId,
    },
    /// A posting the envelope consumes was not supplied, so conservation
    /// cannot be folded. The walk fetches those postings, so this is a gap in
    /// the immutable table and not a gap in the caller's argument.
    ConsumedPostingMissing(PostingId),
    /// The row records no canonical version, so a recompute would hash a
    /// different preimage than the one that wrote it. Migration 018 added the
    /// column, and a row written before it cannot say which version it used.
    UnknownCanonicalVersion,
    /// The row was written under a canonical version this build cannot
    /// reproduce, so its id is not recomputable here.
    ForeignCanonicalVersion {
        /// The version the row records.
        stored: u8,
        /// The version this build hashes with.
        current: u8,
    },
    /// An amount overflowed while folding this record.
    Overflow,
}

/// Check that an envelope conserves value in every asset it touches.
///
/// `consumed` must hold every posting `envelope.consumes()` names, the same
/// contract [`account_deltas`](crate::totals::account_deltas) states. A missing
/// one is reported rather than skipped, because an absent posting is itself a
/// finding.
///
/// A compaction passes this like any other entry: it consumes a live set and
/// creates their net, so the two sides agree. It is balance neutral by
/// construction and needs no exemption here.
pub fn check_conservation(envelope: &Envelope, consumed: &[Posting]) -> Vec<RecordFault> {
    let by_id: HashMap<PostingId, &Posting> = consumed.iter().map(|p| (p.id, p)).collect();

    let mut consumed_sums: HashMap<AssetId, i128> = HashMap::new();
    let mut created_sums: HashMap<AssetId, i128> = HashMap::new();
    let mut faults = Vec::new();

    for id in envelope.consumes() {
        match by_id.get(id) {
            Some(posting) => fold(&mut consumed_sums, &posting.signed(), &mut faults),
            None => faults.push(RecordFault::ConsumedPostingMissing(*id)),
        }
    }
    if !faults.is_empty() {
        return faults;
    }
    for new in envelope.creates() {
        fold(&mut created_sums, &new.signed(), &mut faults);
    }

    let mut assets: Vec<AssetId> = consumed_sums
        .keys()
        .chain(created_sums.keys())
        .copied()
        .collect();
    assets.sort();
    assets.dedup();

    for asset in assets {
        let consumed = consumed_sums.get(&asset).copied().unwrap_or(0);
        let created = created_sums.get(&asset).copied().unwrap_or(0);
        if consumed != created {
            faults.push(RecordFault::ConservationViolation {
                asset,
                consumed,
                created,
            });
        }
    }
    faults
}

/// Check that the stored id is the hash of the stored bytes.
///
/// `canonical_version` is the version the row records. The version byte is part
/// of the preimage, so a recompute is only meaningful against the version that
/// wrote the row. `None` and a foreign version each report themselves rather
/// than producing a mismatch, because an unverifiable row is not a tampered
/// one, and calling it tampered is the trap this check exists to avoid.
pub fn check_id(
    envelope: &Envelope,
    stored: TransferId,
    canonical_version: Option<u8>,
) -> Option<RecordFault> {
    match canonical_version {
        None => Some(RecordFault::UnknownCanonicalVersion),
        Some(version) if version != CANONICAL_VERSION => {
            Some(RecordFault::ForeignCanonicalVersion {
                stored: version,
                current: CANONICAL_VERSION,
            })
        }
        Some(_) => {
            let recomputed = envelope_id(envelope);
            (recomputed != stored).then_some(RecordFault::IdMismatch { stored, recomputed })
        }
    }
}

fn fold(sums: &mut HashMap<AssetId, i128>, amount: &Amount, faults: &mut Vec<RecordFault>) {
    let entry = sums.entry(amount.asset_id()).or_insert(0);
    match entry.checked_add(amount.minor_units()) {
        Some(next) => *entry = next,
        None => faults.push(RecordFault::Overflow),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::{AccountId, Asset, EnvelopeBuilder, NewPosting, Side, TransferId};
    use std::sync::Arc;

    fn asset() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
    }

    fn money(value: i64) -> Amount {
        Amount::from((value, asset()))
    }

    fn posting(index: u16, owner: i64, side: Side, value: i64) -> Posting {
        Posting::new(
            PostingId {
                transfer: TransferId([0x11; 32]),
                index,
            },
            AccountId::new(owner),
            side,
            money(value),
        )
        .expect("a test magnitude is not negative")
    }

    #[test]
    fn a_balanced_envelope_has_no_fault() {
        let consumed = posting(0, 1, Side::Credit, 100);
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![consumed.id])
            .creates(vec![NewPosting::new(
                AccountId::new(2),
                Side::Credit,
                money(100),
            )])
            .build();

        assert!(check_conservation(&envelope, &[consumed]).is_empty());
    }

    /// Both sides are a debit and a credit that cancel, so conservation holds
    /// even though nothing was consumed. That is the shape `totals` reports
    /// differently.
    #[test]
    fn a_deposit_conserves_as_zero_against_zero() {
        let envelope = EnvelopeBuilder::new()
            .creates(vec![
                NewPosting::new(AccountId::new(99), Side::Debit, money(500)),
                NewPosting::new(AccountId::new(1), Side::Credit, money(500)),
            ])
            .build();

        assert!(check_conservation(&envelope, &[]).is_empty());
    }

    #[test]
    fn created_value_is_reported_per_asset() {
        let consumed = posting(0, 1, Side::Credit, 100);
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![consumed.id])
            .creates(vec![NewPosting::new(
                AccountId::new(2),
                Side::Credit,
                money(140),
            )])
            .build();

        assert_eq!(
            check_conservation(&envelope, &[consumed]),
            vec![RecordFault::ConservationViolation {
                asset: AssetId::new(1),
                consumed: 100,
                created: 140,
            }]
        );
    }

    /// Without the posting the two sides cannot be compared, so a conservation
    /// violation on top of it would be a second, invented finding.
    #[test]
    fn a_missing_consumed_posting_stops_the_fold() {
        let id = PostingId {
            transfer: TransferId([0x11; 32]),
            index: 7,
        };
        let envelope = EnvelopeBuilder::new()
            .consumes(vec![id])
            .creates(vec![NewPosting::new(
                AccountId::new(2),
                Side::Credit,
                money(100),
            )])
            .build();

        assert_eq!(
            check_conservation(&envelope, &[]),
            vec![RecordFault::ConsumedPostingMissing(id)]
        );
    }

    #[test]
    fn an_untouched_envelope_recomputes_to_its_id() {
        let envelope = EnvelopeBuilder::new()
            .creates(vec![NewPosting::new(
                AccountId::new(1),
                Side::Credit,
                money(100),
            )])
            .build();
        let id = envelope_id(&envelope);

        assert_eq!(check_id(&envelope, id, Some(CANONICAL_VERSION)), None);
    }

    #[test]
    fn an_edited_envelope_reports_a_mismatch() {
        let envelope = EnvelopeBuilder::new()
            .creates(vec![NewPosting::new(
                AccountId::new(1),
                Side::Credit,
                money(100),
            )])
            .build();
        let stored = TransferId([0x00; 32]);

        assert_eq!(
            check_id(&envelope, stored, Some(CANONICAL_VERSION)),
            Some(RecordFault::IdMismatch {
                stored,
                recomputed: envelope_id(&envelope),
            })
        );
    }

    /// The trap this check exists for. The version byte is in the preimage, so
    /// recomputing a row written under an older version would call every such
    /// row tampered.
    #[test]
    fn a_row_with_no_version_is_unverifiable_and_not_tampered() {
        let envelope = EnvelopeBuilder::new()
            .creates(vec![NewPosting::new(
                AccountId::new(1),
                Side::Credit,
                money(100),
            )])
            .build();

        assert_eq!(
            check_id(&envelope, TransferId([0x00; 32]), None),
            Some(RecordFault::UnknownCanonicalVersion)
        );
        assert_eq!(
            check_id(
                &envelope,
                TransferId([0x00; 32]),
                Some(CANONICAL_VERSION - 1)
            ),
            Some(RecordFault::ForeignCanonicalVersion {
                stored: CANONICAL_VERSION - 1,
                current: CANONICAL_VERSION,
            })
        );
    }
}
