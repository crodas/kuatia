//! The [`Envelope`]: the atomic unit a [`Transfer`](crate::Transfer) resolves
//! into.

use crate::ids::{AccountId, AccountSnapshotId, BookId, PostingId};
use crate::posting::NewPosting;
use crate::transfer::REFERENCE_KEY;
use crate::value_date::ValueDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Free-form key→value metadata.
pub type Metadata = BTreeMap<String, Vec<u8>>;

/// The metadata key that marks an envelope as a compaction. Reserved, because a
/// compaction is the ledger's own entry and a reader must be able to tell it
/// from the business entries it sits between.
pub const COMPACTION_KEY: &str = "compaction";

/// The metadata key that marks an envelope as the reversal of another entry.
/// Reserved, because a turnover reads it: a reversal re-creates a consumed leg
/// with no payer, which is the shape of a minted leg, and the two record
/// opposite things.
pub const REVERSAL_KEY: &str = "reversal";

/// The unit of atomicity: all of its consumptions and creations apply together
/// or not at all. This is the resolved, internal form that `resolve` produces
/// from a [`Transfer`](crate::Transfer) intent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Posting ids consumed (spent) by this envelope.
    pub consumes: Vec<PostingId>,
    /// New postings created by this envelope.
    pub creates: Vec<NewPosting>,
    /// Account version pins for optimistic concurrency.
    pub account_snapshots: Vec<AccountSnapshotId>,
    /// Book this envelope belongs to.
    pub book: BookId,
    /// Day this entry takes effect; `None` means the day it was committed.
    pub value_date: Option<ValueDate>,
    /// Free-form key-value metadata.
    pub metadata: Metadata,
}

impl Envelope {
    /// Posting ids consumed (spent) by this envelope.
    pub fn consumes(&self) -> &[PostingId] {
        &self.consumes
    }

    /// New postings created by this envelope.
    pub fn creates(&self) -> &[NewPosting] {
        &self.creates
    }

    /// Account version pins for optimistic concurrency.
    pub fn account_snapshots(&self) -> &[AccountSnapshotId] {
        &self.account_snapshots
    }

    /// Book this envelope belongs to.
    pub fn book(&self) -> BookId {
        self.book
    }

    /// Day this entry takes effect; `None` means the day it was committed.
    pub fn value_date(&self) -> Option<ValueDate> {
        self.value_date
    }

    /// Free-form key-value metadata.
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    /// The reference the caller gave this entry, under the reserved
    /// [`REFERENCE_KEY`](crate::REFERENCE_KEY). Bytes and not a string, because
    /// a caller that writes the map directly is not held to the UTF-8 that
    /// [`TransferBuilder::reference`](crate::TransferBuilder::reference)
    /// writes.
    pub fn reference(&self) -> Option<&[u8]> {
        self.metadata.get(REFERENCE_KEY).map(Vec::as_slice)
    }

    /// Deduplicated, sorted list of account references in the created postings.
    pub fn referenced_accounts(&self) -> Vec<AccountId> {
        let mut ids: Vec<AccountId> = self.creates.iter().map(|p| p.owner).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Set account snapshots.
    pub fn set_account_snapshots(&mut self, snapshots: Vec<AccountSnapshotId>) {
        self.account_snapshots = snapshots;
    }
}

/// The builder that assembles an [`Envelope`].
#[derive(Default)]
pub struct EnvelopeBuilder {
    envelope: Envelope,
}

impl EnvelopeBuilder {
    /// Create an empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the posting ids to consume.
    pub fn consumes(mut self, ids: Vec<PostingId>) -> Self {
        self.envelope.consumes = ids;
        self
    }

    /// Set the new postings to create.
    pub fn creates(mut self, postings: Vec<NewPosting>) -> Self {
        self.envelope.creates = postings;
        self
    }

    /// Set the book.
    pub fn book(mut self, book: BookId) -> Self {
        self.envelope.book = book;
        self
    }

    /// Set the day this entry takes effect.
    pub fn value_date(mut self, value_date: ValueDate) -> Self {
        self.envelope.value_date = Some(value_date);
        self
    }

    /// Set the account version pins.
    pub fn account_snapshots(mut self, snapshots: Vec<AccountSnapshotId>) -> Self {
        self.envelope.account_snapshots = snapshots;
        self
    }

    /// Set the free-form metadata.
    pub fn metadata(mut self, metadata: Metadata) -> Self {
        self.envelope.metadata = metadata;
        self
    }

    /// Consume the builder and return the [`Envelope`].
    pub fn build(self) -> Envelope {
        self.envelope
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TransferBuilder;
    use crate::asset::Asset;
    use crate::ids::AssetId;
    use std::sync::Arc;

    fn usd() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
    }

    #[test]
    fn reference_reads_back_what_the_builder_wrote() {
        let transfer = TransferBuilder::new()
            .transfer(AccountId::new(1), AccountId::new(2), (100, &usd()))
            .reference("sale_document:7")
            .build()
            .expect("amounts convert");
        let envelope = EnvelopeBuilder::new()
            .metadata(transfer.metadata.clone())
            .build();

        assert_eq!(envelope.reference(), Some(&b"sale_document:7"[..]));
    }

    #[test]
    fn no_reference_set_is_none() {
        assert_eq!(EnvelopeBuilder::new().build().reference(), None);
    }

    #[test]
    fn a_reference_written_as_raw_bytes_still_reads_back() {
        let mut metadata = Metadata::new();
        metadata.insert(REFERENCE_KEY.to_string(), vec![0xff, 0x00, 0xfe]);
        let envelope = EnvelopeBuilder::new().metadata(metadata).build();

        assert_eq!(envelope.reference(), Some(&[0xff, 0x00, 0xfe][..]));
    }

    #[test]
    fn an_unrelated_metadata_key_is_not_a_reference() {
        let mut metadata = Metadata::new();
        metadata.insert("note".to_string(), b"hello".to_vec());
        let envelope = EnvelopeBuilder::new().metadata(metadata).build();

        assert_eq!(envelope.reference(), None);
    }
}
