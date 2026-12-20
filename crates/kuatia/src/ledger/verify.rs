//! The audit walk: prove that the store still holds what the ledger claimed.
//!
//! The library's claim is that it is auditable by construction. Until this
//! walk, nothing checked the claim. Every architecture record asserts an
//! invariant and each one was enforced at write time only, so a row edited in
//! the database afterwards, or a hot index that drifted, had nothing to catch
//! it (ADR-0031).
//!
//! Five checks, each tied to the record whose claim it tests:
//!
//! 1. **Conservation**, per transfer and per asset. The core safety invariant.
//! 2. **Tamper evidence**: the stored id is the hash of the stored bytes
//!    (ADR-0015).
//! 3. **Live-index agreement**: a live row is a real posting that no committed
//!    envelope consumed. ADR-0010 calls the hot index disposable, and this is
//!    what makes that true.
//! 4. **Cache-point agreement**: the newest cache point of each `(account,
//!    asset)` equals the fold up to its watermark. ADR-0011 states that
//!    correctness never depends on the cache.
//! 5. **Account chains**: each version chain is contiguous, and every snapshot
//!    pin a transfer recorded matches some version of that account.
//!
//! The walk crosses every account, which ADR-0020 forbids of a read on the
//! request path. It is an administrative operation whose cost the caller
//! accepts, it folds no value across accounts, and it pages. ADR-0031 states
//! that exemption, so that the next reader does not take it for the kind of
//! aggregate the rule removed.
//!
//! It is a point-in-time walk. The transfer log pages by commit time, which is
//! not unique, so a commit that lands during the walk can be read twice or
//! missed. Run it against a quiesced ledger when the answer must be exact.

use std::collections::{HashMap, HashSet};

use tracing::instrument;

use kuatia_core::internals;
use kuatia_core::{
    AccountId, Amount, AssetId, PostingId, PostingState, RecordFault, TransferId, account_hash,
    check_conservation, check_id,
};
use kuatia_storage::store::TransferQuery;

use super::Ledger;
use super::balance::fold_tail;
use crate::error::LedgerError;

/// How many rows one page of the walk reads.
const PAGE: u32 = 512;

/// What the walk found. An empty [`findings`](Self::findings) is a ledger that
/// proves every claim the records make about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    /// Committed transfers read.
    pub transfers_checked: u64,
    /// Live postings read.
    pub live_postings_checked: u64,
    /// Accounts whose version chain was walked.
    pub accounts_checked: u64,
    /// Cache points re-folded.
    pub cache_points_checked: u64,
    /// Everything the walk could not reconcile, in the order it was found.
    pub findings: Vec<Finding>,
}

impl VerifyReport {
    /// True when the walk reconciled everything it read.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }
}

/// One thing the walk could not reconcile.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Finding {
    /// A stored record does not prove what it claimed. The fault says how.
    Record {
        /// The transfer at fault.
        transfer: TransferId,
        /// What did not reconcile.
        fault: RecordFault,
    },
    /// A row in the live index names a posting the immutable table does not
    /// hold, so the index invented value.
    OrphanLivePosting {
        /// The live row with no immutable record.
        posting: PostingId,
    },
    /// A posting a transfer created is in neither the live index nor the
    /// consumed set of any transfer, so value left the ledger with no entry to
    /// account for it.
    MissingLivePosting {
        /// The posting that should be live and is not.
        posting: PostingId,
        /// The transfer that created it.
        created_by: TransferId,
    },
    /// A posting a committed envelope consumed is still in the live index, so
    /// it can be spent a second time.
    SpentButStillLive {
        /// The posting that is both spent and live.
        posting: PostingId,
        /// The transfer that consumed it.
        consumed_by: TransferId,
    },
    /// A cache point does not equal the fold of the history up to its
    /// watermark, so a cached read answers differently from the live sum.
    CachePointDrift {
        /// The account the point belongs to.
        account: AccountId,
        /// The asset the point covers.
        asset: AssetId,
        /// The balance the point stores.
        stored: Amount,
        /// The balance the fold produces.
        recomputed: Amount,
        /// The watermark the point claims to cover.
        watermark: i64,
    },
    /// An account's version chain skips or repeats a version, so a version was
    /// written outside the one transition path.
    VersionChainBreak {
        /// The account whose chain is broken.
        account: AccountId,
        /// The version the chain required next.
        expected: u64,
        /// The version it holds instead.
        found: u64,
    },
    /// A transfer pinned an account snapshot that matches no version of that
    /// account, so either the chain or the transfer was edited.
    UnknownAccountSnapshot {
        /// The account the pin names.
        account: AccountId,
        /// The transfer that carries the pin.
        transfer: TransferId,
    },
}

impl Ledger {
    /// Walk the store and check that it holds what the ledger claimed.
    ///
    /// This reads the whole transfer log, the whole live index and every
    /// account, so its cost grows with the ledger. It is an administrative
    /// operation and not a request-path read. See the module documentation for
    /// the five checks and for why the walk is point-in-time.
    #[instrument(skip(self), name = "ledger.verify")]
    pub async fn verify(&self) -> Result<VerifyReport, LedgerError> {
        let mut report = VerifyReport {
            transfers_checked: 0,
            live_postings_checked: 0,
            accounts_checked: 0,
            cache_points_checked: 0,
            findings: Vec::new(),
        };

        let walked = self.walk_transfers(&mut report).await?;
        self.walk_live_index(&mut report, &walked).await?;
        self.walk_accounts(&mut report, &walked.snapshots).await?;
        self.walk_cache_points(&mut report, &walked.keys).await?;

        Ok(report)
    }

    /// Checks 1 and 2, plus the sets the later checks need.
    async fn walk_transfers(&self, report: &mut VerifyReport) -> Result<Walked, LedgerError> {
        let mut walked = Walked::default();
        let mut offset = 0u32;
        loop {
            let page = self
                .store
                .query_transfers(&TransferQuery {
                    limit: Some(PAGE),
                    offset: Some(offset),
                    ..Default::default()
                })
                .await?;
            if page.items.is_empty() {
                break;
            }
            for record in &page.items {
                let id = record.receipt.transfer_id;
                report.transfers_checked += 1;

                let consumed = if record.envelope.consumes().is_empty() {
                    Vec::new()
                } else {
                    self.store.get_postings(record.envelope.consumes()).await?
                };
                for fault in check_conservation(&record.envelope, &consumed) {
                    report.findings.push(Finding::Record {
                        transfer: id,
                        fault,
                    });
                }
                if let Some(fault) = check_id(&record.envelope, id, record.canonical_version) {
                    report.findings.push(Finding::Record {
                        transfer: id,
                        fault,
                    });
                }

                for posting in record.envelope.consumes() {
                    walked.consumed.insert(*posting, id);
                }
                for pin in record.envelope.account_snapshots() {
                    walked
                        .snapshots
                        .entry(pin.account)
                        .or_default()
                        .push((id, pin.snapshot_id));
                }
                for (index, new) in record.envelope.creates().iter().enumerate() {
                    walked.keys.insert((new.owner, new.asset()));
                    if let Ok(index) = u16::try_from(index) {
                        walked.created.insert(
                            PostingId {
                                transfer: id,
                                index,
                            },
                            id,
                        );
                    }
                }
                for posting in &consumed {
                    walked.keys.insert((posting.owner, posting.asset()));
                }
            }
            offset = offset.saturating_add(PAGE);
        }
        Ok(walked)
    }

    /// Check 3. The live index and the transfer log must agree in both
    /// directions: every live row is a real posting that nothing consumed, and
    /// every posting a transfer created is live unless a transfer consumed it.
    ///
    /// The second direction is the one that catches value removed from the
    /// index out of band. Without it a posting deleted from the live index is
    /// invisible, because nothing else in the walk reads that row's absence.
    async fn walk_live_index(
        &self,
        report: &mut VerifyReport,
        walked: &Walked,
    ) -> Result<(), LedgerError> {
        let consumed = &walked.consumed;
        let mut live: HashSet<PostingId> = HashSet::new();
        let mut after = None;
        loop {
            let page = self.store.page_live_postings(after, PAGE).await?;
            if page.is_empty() {
                break;
            }
            after = page.last().map(|p| p.id);
            report.live_postings_checked += page.len() as u64;

            let ids: Vec<PostingId> = page.iter().map(|p| p.id).collect();
            live.extend(ids.iter().copied());
            for (id, state) in ids.iter().zip(self.store.get_posting_states(&ids).await?) {
                if state == PostingState::Missing {
                    report
                        .findings
                        .push(Finding::OrphanLivePosting { posting: *id });
                }
                if let Some(transfer) = consumed.get(id) {
                    report.findings.push(Finding::SpentButStillLive {
                        posting: *id,
                        consumed_by: *transfer,
                    });
                }
            }
        }

        let mut absent: Vec<(PostingId, TransferId)> = walked
            .created
            .iter()
            .filter(|(id, _)| !consumed.contains_key(*id) && !live.contains(*id))
            .map(|(id, transfer)| (*id, *transfer))
            .collect();
        absent.sort_by_key(|(id, _)| *id);
        for (posting, created_by) in absent {
            report.findings.push(Finding::MissingLivePosting {
                posting,
                created_by,
            });
        }
        Ok(())
    }

    /// Check 5. A contiguous version chain, and a pin that names a real
    /// version.
    async fn walk_accounts(
        &self,
        report: &mut VerifyReport,
        snapshots: &HashMap<AccountId, Vec<(TransferId, [u8; 32])>>,
    ) -> Result<(), LedgerError> {
        for head in self.store.list_accounts().await? {
            report.accounts_checked += 1;
            let history = self.store.get_account_history(&head.id).await?;

            let mut hashes: HashSet<[u8; 32]> = HashSet::with_capacity(history.len());
            for (index, version) in history.iter().enumerate() {
                let expected = index as u64 + 1;
                if version.version != expected {
                    report.findings.push(Finding::VersionChainBreak {
                        account: head.id,
                        expected,
                        found: version.version,
                    });
                }
                hashes.insert(account_hash(version));
            }

            for (transfer, pin) in snapshots.get(&head.id).into_iter().flatten() {
                if !hashes.contains(pin) {
                    report.findings.push(Finding::UnknownAccountSnapshot {
                        account: head.id,
                        transfer: *transfer,
                    });
                }
            }
        }
        Ok(())
    }

    /// Check 4. The newest cache point of each key must equal the fold up to
    /// its own watermark.
    ///
    /// Only the newest point is walked. Every current read takes the closest
    /// point at or before now, which is this one, and enumerating the older
    /// rows would need a second unbounded read for a row no read reaches.
    async fn walk_cache_points(
        &self,
        report: &mut VerifyReport,
        keys: &HashSet<(AccountId, AssetId)>,
    ) -> Result<(), LedgerError> {
        let mut sorted: Vec<(AccountId, AssetId)> = keys.iter().copied().collect();
        sorted.sort();
        // The whole key set in one read. The walk crosses every account, so
        // this is the one place where that read is allowed to be large
        // (ADR-0031).
        let points = self
            .store
            .get_closest_balance_projections(&sorted, i64::MAX)
            .await?;
        for ((account, asset), point) in sorted.into_iter().zip(points) {
            let Some(point) = point else {
                continue;
            };
            report.cache_points_checked += 1;

            let watermark = point.point.watermark;
            let fold = fold_tail(
                self.store.as_ref(),
                &account,
                &asset,
                None,
                Some(watermark.saturating_add(1)),
            )
            .await?;
            if fold.delta != internals::signed(&point.point.balance) {
                let asset_def = self.asset_by_id(asset).await?;
                report.findings.push(Finding::CachePointDrift {
                    account,
                    asset,
                    stored: point.point.balance.clone(),
                    recomputed: internals::from_signed(asset_def, fold.delta),
                    watermark,
                });
            }
        }
        Ok(())
    }
}

/// What the transfer walk collects for the checks that follow it.
#[derive(Default)]
struct Walked {
    /// Every consumed posting, and the transfer that consumed it.
    consumed: HashMap<PostingId, TransferId>,
    /// Every posting the log says a transfer created, and the transfer that
    /// created it. A created posting that nothing consumed must still be live,
    /// and the id needs no store read: it is the transfer plus the position of
    /// the posting in the envelope.
    created: HashMap<PostingId, TransferId>,
    /// Every account snapshot pin, grouped by the account it names.
    snapshots: HashMap<AccountId, Vec<(TransferId, [u8; 32])>>,
    /// Every `(account, asset)` the log touches, which is where a cache point
    /// can exist.
    keys: HashSet<(AccountId, AssetId)>,
}
