//! The commit engine: resolve, validate, apply atomically, reverse.
//!
//! This is the deep core of the ledger. Every commit resolves a [`Transfer`]
//! intent into a concrete [`Envelope`], and validates it against loaded state
//! in the pure core. It then hands the validated effects to the atomic
//! [`commit_envelope`](kuatia_storage::store::CommitStore::commit_envelope) of
//! the store.
//!
//! The store applies them in one transaction, and re-checks the stateful guards
//! inside it. So there is no half-applied state, and nothing to recover after a
//! crash (ADR-0012, which supersedes the write-ahead saga of the dumb-storage saga recovery).

use std::collections::HashMap;
use tracing::instrument;

use kuatia_core::{
    Account, AccountId, AssetId, BatchOverlay, Book, CANONICAL_VERSION, DEFAULT_BOOK, Envelope,
    EnvelopeBuilder, Leg, MovementDraft, NewPosting, Plan, PlanInput, Posting, PostingFilter,
    PostingId, Receipt, ResolveInput, Transfer, TransferBuilder, TransferError, TransferId,
    ValidationError, account_snapshot_id, draft_movements, envelope_id, required_state,
    resolve_envelope, reversal_metadata, side_to_consume, validate_and_plan,
};
use kuatia_types::{Amount, Direction};

use kuatia_storage::error::StoreError;
use kuatia_storage::events::{LedgerEvent, LedgerEventKind};
use kuatia_storage::store::{
    BatchOutcome, CommitOutcome, CommitRejection, CommitRequest, PostingScope, TransferRecord,
};

use super::balance::guard_commit_time;
use super::{Ledger, now_millis};
use crate::error::LedgerError;

/// State loaded in phase 1, passed to the pure validation in phase 2.
struct LoadedState {
    /// The postings the envelope consumes.
    consumed_postings: Vec<Posting>,
    /// The accounts the envelope refers to.
    accounts: HashMap<AccountId, Account>,
    /// The book that gates this transfer, if one is loaded. `None` is the
    /// unrestricted default.
    book: Option<Book>,
}

impl Ledger {
    // -----------------------------------------------------------------------
    // Validation phases: load (read state) -> plan (pure validate)
    // -----------------------------------------------------------------------

    /// Load every piece of state validation needs.
    #[instrument(skip(self, envelope, known), name = "ledger.load")]
    async fn load(
        &self,
        envelope: &Envelope,
        known: &HashMap<AccountId, Account>,
    ) -> Result<LoadedState, LedgerError> {
        self.load_over(envelope, None, known).await
    }

    /// Load validation state, with what a batch has already planned folded in.
    ///
    /// One thing differs from a single commit: a consumed posting the batch
    /// created is not in the store, so it comes from the overlay.
    ///
    /// `known` holds the accounts a caller has already read. Resolution reads
    /// every account this will ask for, so on that path `known` is the whole
    /// answer and nothing is fetched here. It is a filter and not a fallback:
    /// whatever is missing is fetched, so there is no second code path that
    /// runs only when something has gone wrong.
    async fn load_over(
        &self,
        envelope: &Envelope,
        overlay: Option<&BatchOverlay>,
        known: &HashMap<AccountId, Account>,
    ) -> Result<LoadedState, LedgerError> {
        let mut consumed_postings: Vec<Posting> = Vec::new();
        let mut from_store: Vec<PostingId> = Vec::new();
        for id in envelope.consumes() {
            match overlay.and_then(|o| o.created(id)) {
                Some(posting) => consumed_postings.push(posting.clone()),
                None => from_store.push(*id),
            }
        }
        if !from_store.is_empty() {
            consumed_postings.extend(self.store.get_postings(&from_store).await?);
        }

        // The pure core names exactly what validation will read; iterate that
        // key-set so the loader cannot silently under-fetch (a missing balance
        // key defaults to zero and would flip an overdraft decision).
        let required = required_state(envelope, &consumed_postings);

        let missing: Vec<AccountId> = required
            .accounts
            .iter()
            .filter(|id| !known.contains_key(id))
            .copied()
            .collect();
        let mut accounts: HashMap<AccountId, Account> = required
            .accounts
            .iter()
            .filter_map(|id| known.get(id).map(|a| (*id, a.clone())))
            .collect();
        if !missing.is_empty() {
            accounts.extend(
                self.store
                    .get_accounts(&missing)
                    .await?
                    .into_iter()
                    .map(|a| (a.id, a)),
            );
        }

        // Load the gating book. A missing named (non-default) book is an error;
        // a missing default book means "unrestricted" (no policy to enforce).
        let book_id = envelope.book();
        let book = match self.store.get_book(&book_id).await {
            Ok(b) => Some(b),
            Err(StoreError::NotFound(_)) if book_id == DEFAULT_BOOK => None,
            Err(StoreError::NotFound(_)) => return Err(LedgerError::BookNotFound(book_id)),
            Err(e) => return Err(e.into()),
        };

        Ok(LoadedState {
            consumed_postings,
            accounts,
            book,
        })
    }

    /// Run pure validation over the loaded state and produce a plan.
    fn plan(&self, envelope: &Envelope, loaded: &LoadedState) -> Result<Plan, LedgerError> {
        let input = PlanInput {
            envelope,
            consumed_postings: &loaded.consumed_postings,
            accounts: &loaded.accounts,
            book: loaded.book.as_ref(),
        };
        Ok(validate_and_plan(input)?)
    }

    // -----------------------------------------------------------------------
    // Resolve: Transfer (intent) -> Envelope (concrete postings)
    // -----------------------------------------------------------------------

    /// Convert a [`Transfer`] intent into a concrete [`Envelope`].
    ///
    /// The decision is pure ([`kuatia_core::draft_movements`] plus
    /// [`kuatia_core::resolve_envelope`]), and this method loads the state
    /// those functions need and nothing else. Pass 1 nets each side per
    /// (account, asset) and names the accounts to load. Pass 2 covers each net
    /// from the legs its account already holds.
    ///
    /// Every account that owes a net has its live set read, which is what lets
    /// an entry prove its own correctness. The cost falls hardest at the
    /// boundary of the ledger, where value enters: that account holds the
    /// largest live set there is, and `compact` is what bounds it.
    #[instrument(skip(self, transfer), name = "ledger.resolve")]
    pub async fn resolve(&self, transfer: &Transfer) -> Result<Envelope, LedgerError> {
        Ok(self.resolve_over(transfer, None).await?.0)
    }

    /// Resolve against the committed live set, adjusted by what a batch has
    /// already planned.
    ///
    /// `overlay` is `None` for a single commit. In a batch it is what lets a
    /// leg select a posting that an earlier request in the same batch created.
    /// The store does not hold that posting yet.
    /// Returns the envelope and the accounts it read, so the commit that
    /// follows does not read them a second time.
    async fn resolve_over(
        &self,
        transfer: &Transfer,
        overlay: Option<&BatchOverlay>,
    ) -> Result<(Envelope, HashMap<AccountId, Account>), LedgerError> {
        let draft = draft_movements(transfer)?;

        // Every account the rest of this commit reads, in one call.
        //
        // The two drafts name the whole set. Every leg `resolve_envelope`
        // builds belongs to a movement destination, which is exactly
        // `draft.credits`, or to one of the accounts that owes a net. So this
        // set covers the flags pass 2 reads, the snapshots pinned below, and
        // the accounts validation reads after that.
        let ids = draft_accounts(&draft);
        let accounts: HashMap<AccountId, Account> = self
            .store
            .get_accounts(&ids)
            .await?
            .into_iter()
            .map(|a| (a.id, a))
            .collect();

        let mut available: HashMap<(AccountId, AssetId), Vec<Posting>> = HashMap::new();

        // A net is covered by selection only when the account may not create
        // the leg that would settle it. A ceiling account settles a debit by
        // taking a debit leg, and every other account settles a credit by
        // taking a credit leg, so neither reads a live set for that side.
        for debit in &draft.debits {
            let take = side_to_consume(&accounts, &debit.account);
            if take == Direction::Debit {
                continue;
            }
            self.load_available(debit, take, overlay, &mut available)
                .await?;
        }
        for credit in &draft.credits {
            let take = side_to_consume(&accounts, &credit.account);
            if take == Direction::Credit {
                continue;
            }
            self.load_available(credit, take, overlay, &mut available)
                .await?;
        }

        let mut envelope = resolve_envelope(ResolveInput {
            transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })?;

        // The snapshots come from the accounts already read, and the set and
        // its order stay exactly what the envelope references. They are hashed
        // into the content address, so a superset may be fetched above but a
        // superset must never reach the envelope.
        let referenced = envelope.referenced_accounts();
        let mut snapshots = Vec::with_capacity(referenced.len());
        for id in &referenced {
            let account = accounts.get(id).ok_or(LedgerError::AccountNotFound(*id))?;
            snapshots.push(account_snapshot_id(account));
        }
        envelope.set_account_snapshots(snapshots);

        Ok((envelope, accounts))
    }

    // -----------------------------------------------------------------------
    // Commit: resolve (read-only) then apply atomically
    // -----------------------------------------------------------------------

    /// Move `amount` out of `debit` and into `credit`, and commit it under
    /// `reference`.
    ///
    /// This is the whole API for the common case. A payment, a deposit and a
    /// withdrawal are this one call. The balance constraint of the account on
    /// the debit side is what tells them apart. Reach for [`TransferBuilder`]
    /// and [`commit`](Self::commit) for a book, a value date, or more than one
    /// movement in one atomic entry.
    ///
    /// The reference is not optional. A transfer id is the hash of its
    /// content, and a debit account that permits overdraft consumes nothing.
    /// So two calls of the same amount between the same pair of accounts would
    /// be one transfer, and the second commit would report a replay. Give each
    /// one its own reference, and repeat a reference to make a retry
    /// idempotent.
    pub async fn transfer<A>(
        &self,
        debit: impl TryInto<AccountId, Error: Into<TransferError>>,
        credit: impl TryInto<AccountId, Error: Into<TransferError>>,
        amount: A,
        reference: impl Into<String>,
    ) -> Result<Receipt, LedgerError>
    where
        A: TryInto<Amount>,
        A::Error: Into<TransferError>,
    {
        let transfer = TransferBuilder::new()
            .transfer(debit, credit, amount)
            .reference(reference)
            .build()?;
        self.commit(transfer).await
    }

    /// Commit a [`Transfer`] intent. It resolves the transfer into a concrete
    /// envelope, then validates and applies it atomically. Resolution is
    /// read-only, and the apply is one store transaction, so a crash leaves no
    /// partial state.
    #[instrument(skip(self, transfer), fields(book = transfer.book.0), name = "ledger.commit")]
    pub async fn commit(&self, transfer: Transfer) -> Result<Receipt, LedgerError> {
        let at = transfer.created_at;
        let (envelope, accounts) = self.resolve_over(&transfer, None).await?;
        self.commit_envelope_at(envelope, at, accounts).await
    }

    /// Commit a pre-resolved [`Envelope`]. It validates the envelope against
    /// loaded state, then applies the validated effects through the atomic
    /// [`commit_envelope`](kuatia_storage::store::CommitStore::commit_envelope)
    /// of the store.
    ///
    /// That is one transaction. It spends the consumed postings, creates the
    /// new ones, stores the transfer, and appends the committed event. It also
    /// re-checks double-spend and freeze/close inside itself, and it reads no
    /// balance (ADR-0034).
    ///
    /// This is the single commit path. `commit()` and `reverse()` both funnel
    /// through it, and it is idempotent on the content-addressed transfer id.
    #[instrument(skip(self, envelope), name = "ledger.commit_envelope")]
    pub async fn commit_envelope(&self, envelope: Envelope) -> Result<Receipt, LedgerError> {
        self.commit_envelope_at(envelope, None, HashMap::new())
            .await
    }

    /// [`commit_envelope`](Self::commit_envelope) with the commit instant an
    /// import supplies. `None` takes the clock.
    ///
    /// The instant is a parameter and not a field of the envelope, because the
    /// envelope is what the content address covers. An entry imported with its
    /// original movements therefore keeps the id it had.
    async fn commit_envelope_at(
        &self,
        mut envelope: Envelope,
        at: Option<i64>,
        mut accounts: HashMap<AccountId, Account>,
    ) -> Result<Receipt, LedgerError> {
        // A pre-resolved envelope arrives with no accounts read, so the
        // snapshot backfill reads them here and hands the same set to the load
        // below rather than letting it read them again.
        if envelope.account_snapshots().is_empty() {
            let ids = envelope.referenced_accounts();
            let missing: Vec<AccountId> = ids
                .iter()
                .filter(|id| !accounts.contains_key(id))
                .copied()
                .collect();
            if !missing.is_empty() {
                accounts.extend(
                    self.store
                        .get_accounts(&missing)
                        .await?
                        .into_iter()
                        .map(|a| (a.id, a)),
                );
            }
            let mut snapshots = Vec::with_capacity(ids.len());
            for id in &ids {
                let account = accounts.get(id).ok_or(LedgerError::AccountNotFound(*id))?;
                snapshots.push(account_snapshot_id(account));
            }
            envelope.set_account_snapshots(snapshots);
        }

        self.require_registered_assets(&envelope).await?;

        // Idempotency pre-check: an already-committed transfer returns its receipt
        // without re-validating. The store also guards this atomically.
        let tid = envelope_id(&envelope);
        if let Some(record) = self.store.get_transfer(&tid).await? {
            return Ok(record.receipt);
        }

        // Pure validation against loaded state (conservation, ownership,
        // snapshots, book policy, plus a best-effort floor/freeze read). The store
        // then re-checks the stateful guards strictly inside the commit
        // transaction.
        let loaded = self.load(&envelope, &accounts).await?;
        let plan = self.plan(&envelope, &loaded)?;

        // Index both created and consumed owners; this is also the set the store
        // re-checks for freeze/close/floor.
        let mut involved: Vec<AccountId> =
            plan.postings_to_create.iter().map(|p| p.owner).collect();
        involved.extend(loaded.consumed_postings.iter().map(|p| p.owner));
        involved.sort();
        involved.dedup();

        let ts = match at {
            Some(at) => {
                guard_commit_time(self.store.as_ref(), at, &balance_keys(&plan, &loaded)).await?;
                at
            }
            None => now_millis()?,
        };
        let receipt = Receipt {
            transfer_id: plan.transfer_id,
        };
        let record = TransferRecord {
            envelope: envelope.clone(),
            receipt: receipt.clone(),
            created_at: ts,
            canonical_version: Some(CANONICAL_VERSION),
        };
        let event = LedgerEvent {
            seq: 0,
            timestamp: ts,
            kind: LedgerEventKind::TransferCommitted {
                transfer_id: plan.transfer_id,
            },
        };

        let outcome = self
            .store
            .commit_envelope(CommitRequest {
                transfer_id: plan.transfer_id,
                consume: &plan.postings_to_deactivate,
                create: &plan.postings_to_create,
                record,
                involved: &involved,
                event,
            })
            .await?;
        match outcome {
            CommitOutcome::Committed(r) | CommitOutcome::AlreadyCommitted(r) => Ok(r),
            CommitOutcome::Rejected(reason) => Err(map_rejection(reason)),
        }
    }

    // -----------------------------------------------------------------------
    // Commit a batch: sequential semantics, one atomic effect
    // -----------------------------------------------------------------------

    /// Commit several transfers as one atomic unit, applied in order.
    ///
    /// The movements of one transfer are simultaneous, so none of them can
    /// spend what another creates. A consumed posting always names a posting
    /// that is already committed. The transfers of a batch are sequential
    /// instead. Transfer `k` resolves against the state transfers `0` to `k-1`
    /// produce, and the store applies them in that order inside one
    /// transaction. So a transfer can spend what an earlier one delivered, and
    /// the rule above still holds. That is how an account is funded and spent
    /// from with no commit in between and no compensating unwind.
    ///
    /// Each transfer keeps its own content address, value date, book and
    /// reference, and stays reversible on its own.
    ///
    /// A resolved batch is not a retry token. Resolution reads the live set.
    /// So a second call with the same intents resolves against the state the
    /// first call produced. A second [`commit`](Self::commit) of the same
    /// intent does exactly that too. Idempotency lives in the content address.
    /// A batch whose transfers all resolve to ids that are already committed
    /// moves no value, and it returns the stored receipts.
    ///
    /// # Errors
    ///
    /// [`LedgerError::BatchRejected`] names the position of the transfer at
    /// fault and carries the error it would have produced on its own. Nothing
    /// is applied, the transfers before it included.
    #[instrument(skip(self, transfers), fields(len = transfers.len()), name = "ledger.commit_all")]
    pub async fn commit_all(&self, transfers: &[Transfer]) -> Result<Vec<Receipt>, LedgerError> {
        if transfers.is_empty() {
            return Err(LedgerError::EmptyBatch);
        }
        if transfers.len() > MAX_BATCH_TRANSFERS {
            return Err(LedgerError::BatchTooLarge {
                len: transfers.len(),
                max: MAX_BATCH_TRANSFERS,
            });
        }

        let mut overlay = BatchOverlay::new();
        let mut planned: Vec<PlannedRequest> = Vec::with_capacity(transfers.len());

        for (index, transfer) in transfers.iter().enumerate() {
            let at = |e: LedgerError| LedgerError::BatchRejected {
                index,
                source: Box::new(e),
            };

            let (envelope, accounts) = self
                .resolve_over(transfer, Some(&overlay))
                .await
                .map_err(at)?;
            self.require_registered_assets(&envelope)
                .await
                .map_err(at)?;
            // Each request of the batch hands its own resolve's accounts to its
            // own load, so one read serves both for every transfer in the batch.
            let loaded = self
                .load_over(&envelope, Some(&overlay), &accounts)
                .await
                .map_err(at)?;
            let plan = self.plan(&envelope, &loaded).map_err(at)?;
            overlay
                .absorb(&plan, &loaded.consumed_postings)
                .map_err(|e| at(e.into()))?;

            // Both the created and the consumed owners, which is also the set
            // the store re-checks for freeze, close and the balance bounds.
            let mut involved: Vec<AccountId> =
                plan.postings_to_create.iter().map(|p| p.owner).collect();
            involved.extend(loaded.consumed_postings.iter().map(|p| p.owner));
            involved.sort();
            involved.dedup();

            let ts = match transfer.created_at {
                Some(supplied) => {
                    guard_commit_time(self.store.as_ref(), supplied, &balance_keys(&plan, &loaded))
                        .await
                        .map_err(at)?;
                    supplied
                }
                None => now_millis()?,
            };
            let record = TransferRecord {
                envelope,
                receipt: Receipt {
                    transfer_id: plan.transfer_id,
                },
                created_at: ts,
                canonical_version: Some(CANONICAL_VERSION),
            };
            let event = LedgerEvent {
                seq: 0,
                timestamp: ts,
                kind: LedgerEventKind::TransferCommitted {
                    transfer_id: plan.transfer_id,
                },
            };
            planned.push(PlannedRequest {
                plan,
                involved,
                record,
                event,
            });
        }

        let outcome = self
            .store
            .commit_batch(planned.iter().map(PlannedRequest::request).collect())
            .await?;
        match outcome {
            BatchOutcome::Committed(receipts) | BatchOutcome::AlreadyCommitted(receipts) => {
                Ok(receipts)
            }
            BatchOutcome::Rejected { index, reason } => Err(LedgerError::BatchRejected {
                index,
                source: Box::new(map_rejection(reason)),
            }),
            BatchOutcome::PartialReplay { already } => {
                Err(LedgerError::BatchPartialReplay { already })
            }
        }
    }

    // -----------------------------------------------------------------------
    // Commit each: independent transfers, one outcome each
    // -----------------------------------------------------------------------

    /// Commit several transfers independently, and report the outcome of each.
    ///
    /// The returned vector holds one entry per input, in input order and of the
    /// same length. A refused transfer stops none of the others, which is the
    /// whole reason this verb exists: a caller that sends unrelated payments
    /// wants the ones that are good to apply.
    ///
    /// Reach for [`commit_all`](Self::commit_all) when the transfers belong to
    /// one accounting event, and for
    /// [`run_transfers`](crate::workflow::run_transfers) when a later failure
    /// must undo the earlier legs. Neither of those keeps the successes and
    /// names the failures, and this one does neither unwind nor discard.
    ///
    /// Each transfer is its own store transaction, so no cap applies. The cap
    /// on `commit_all` bounds how long one transaction holds the account-head
    /// locks, and that cost is not paid here.
    ///
    /// Nothing is returned outside the per-transfer entries, because no failure
    /// is global. A store that stops answering reports itself on every entry,
    /// and an empty slice commits nothing, which is an outcome and not a fault.
    /// Write `.into_iter().collect::<Result<Vec<_>, _>>()` for the first error
    /// instead of the whole report.
    #[instrument(skip(self, transfers), fields(len = transfers.len()), name = "ledger.commit_each")]
    pub async fn commit_each(&self, transfers: &[Transfer]) -> Vec<Result<Receipt, LedgerError>> {
        let mut outcomes = Vec::with_capacity(transfers.len());
        for transfer in transfers {
            outcomes.push(self.commit(transfer.clone()).await);
        }
        outcomes
    }

    // -----------------------------------------------------------------------
    // Reverse
    // -----------------------------------------------------------------------

    /// Create and commit a reversal envelope for the given envelope id.
    #[instrument(skip(self), name = "ledger.reverse")]
    pub async fn reverse(&self, id: &TransferId) -> Result<Receipt, LedgerError> {
        let record = self
            .store
            .get_transfer(id)
            .await?
            .ok_or(LedgerError::TransferNotFound(*id))?;

        let original = &record.envelope;

        let created_posting_ids: Vec<PostingId> = original
            .creates()
            .iter()
            .enumerate()
            .map(|(i, _)| PostingId {
                transfer: record.receipt.transfer_id,
                index: i as u16,
            })
            .collect();

        let original_consumed = if original.consumes().is_empty() {
            vec![]
        } else {
            self.store.get_postings(original.consumes()).await?
        };

        let new_postings: Vec<NewPosting> = original_consumed
            .iter()
            .map(|p| NewPosting::new(p.owner, p.amount.clone()))
            .collect();

        // The reversal takes the original's value date, so the period the
        // entry landed in is the period it is undone in. A compensating entry
        // valued on a later day would leave the first period still reporting
        // the amount it is meant to cancel. A caller who wants it dated
        // otherwise builds the envelope and commits that.
        // The marker is what a turnover reads. A re-created leg carries no
        // payer, which is the shape of a minted leg, and a mint records no flow
        // where a reversal records it on both sides.
        let mut reverse_envelope = EnvelopeBuilder::new()
            .consumes(created_posting_ids)
            .creates(new_postings)
            .book(original.book())
            .metadata(reversal_metadata(original.metadata()));
        if let Some(value_date) = original.value_date() {
            reverse_envelope = reverse_envelope.value_date(value_date);
        }
        let reverse_envelope = reverse_envelope.build();

        self.commit_envelope(reverse_envelope).await
    }

    // -----------------------------------------------------------------------
    // Internal: resolve account snapshots
    // -----------------------------------------------------------------------

    /// Read the live postings selection may draw on for one net, folding in
    /// what the batch has already planned.
    ///
    /// `take` is the side selection will consume, and it comes from
    /// [`side_to_consume`], which is the one function that decides it. The net
    /// is oriented onto that side before the read, so a net pointing the other
    /// way would hand selection an empty set and have it mint or refuse against
    /// legs the account holds.
    async fn load_available(
        &self,
        leg: &Leg,
        take: Direction,
        overlay: Option<&BatchOverlay>,
        available: &mut HashMap<(AccountId, AssetId), Vec<Posting>>,
    ) -> Result<(), LedgerError> {
        let key = (leg.account, leg.asset());
        if available.contains_key(&key) {
            return Ok(());
        }
        let net = match overlay {
            Some(overlay) => overlay.widen(leg.account, leg.asset(), take, &leg.amount)?,
            None => leg.amount.clone().into_direction(take),
        };
        let stored = self
            .store
            .get_postings_by_account(
                leg.account.id,
                Some(leg.account.sub),
                PostingScope::Cover(&net),
                PostingFilter::Live,
            )
            .await?;
        let postings = match overlay {
            Some(overlay) => overlay.candidates(leg.account, leg.asset(), &stored),
            None => stored,
        };
        available.insert(key, postings);
        Ok(())
    }
}

/// Every account the two drafts of one transfer name, deduped and sorted.
///
/// Sorted because a set read answers in input order, and a commit takes its
/// account-head locks in ascending order later, so one order throughout is one
/// fewer thing to reason about.
fn draft_accounts(draft: &MovementDraft) -> Vec<AccountId> {
    let mut ids: Vec<AccountId> = draft
        .debits
        .iter()
        .chain(draft.credits.iter())
        .map(|leg| leg.account)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The most transfers one batch can carry.
///
/// A batch is one transaction, and it holds the account-head locks of every
/// request in it. So its length is how long a concurrent writer waits behind
/// it. The cap bounds that wait.
pub const MAX_BATCH_TRANSFERS: usize = 128;

/// The owned parts of one planned request, so a whole batch of
/// [`CommitRequest`]s can borrow from them at the same time.
/// The `(account, asset)` pairs this commit touches, which is the set whose
/// cache points a supplied commit time must sit above. Both sides count: a
/// consumed posting moves the balance of its owner as surely as a created one.
fn balance_keys(plan: &Plan, loaded: &LoadedState) -> Vec<(AccountId, AssetId)> {
    let mut keys: Vec<(AccountId, AssetId)> = plan
        .postings_to_create
        .iter()
        .map(|p| (p.owner, p.asset()))
        .chain(
            loaded
                .consumed_postings
                .iter()
                .map(|p| (p.owner, p.asset())),
        )
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

struct PlannedRequest {
    plan: Plan,
    involved: Vec<AccountId>,
    record: TransferRecord,
    event: LedgerEvent,
}

impl PlannedRequest {
    fn request(&self) -> CommitRequest<'_> {
        CommitRequest {
            transfer_id: self.plan.transfer_id,
            consume: &self.plan.postings_to_deactivate,
            create: &self.plan.postings_to_create,
            record: self.record.clone(),
            involved: &self.involved,
            event: self.event.clone(),
        }
    }
}

/// Map a store-side [`CommitRejection`] to the typed ledger error a caller
/// matches on.
///
/// Only the state an envelope cannot carry reaches here. A balance bound is a
/// rule about which leg an account may create, which the pure core refuses
/// before a transaction opens, so no bound appears in this match.
fn map_rejection(reason: CommitRejection) -> LedgerError {
    match reason {
        CommitRejection::DoubleSpend(id) => LedgerError::DoubleSpend(id),
        CommitRejection::AccountFrozen(id) => {
            LedgerError::Validation(ValidationError::AccountFrozen(id))
        }
        CommitRejection::AccountClosed(id) => {
            LedgerError::Validation(ValidationError::AccountClosed(id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_core::{Account, AccountFlags, Amount, Asset, TransferBuilder};
    use kuatia_storage::mem_store::InMemoryStore;
    use std::collections::BTreeMap;

    /// An amount of `asset` in minor units. An amount compares by asset id, so
    /// a row built here is equivalent to one read back from the registry.
    fn money<V>(asset: AssetId, value: V) -> Amount
    where
        Amount: TryFrom<(V, std::sync::Arc<Asset>)>,
        <Amount as TryFrom<(V, std::sync::Arc<Asset>)>>::Error: std::fmt::Debug,
    {
        Amount::try_from((
            value,
            std::sync::Arc::new(Asset::new(asset, "TEST", "$", 2)),
        ))
        .expect("a non-negative test amount")
    }

    fn acct(id: i64, flags: AccountFlags) -> Account {
        Account {
            id: AccountId::new(id),
            version: 1,
            flags,
            book: kuatia_core::BookId(0),
            metadata: BTreeMap::new(),
        }
    }

    async fn funded_ledger() -> Ledger {
        let ledger = Ledger::new(InMemoryStore::new());
        for (id, p) in [
            (1, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (2, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (3, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT),
            (99, AccountFlags::empty()),
        ] {
            ledger.store().create_account(acct(id, p)).await.unwrap();
        }
        ledger
            .create_asset(Asset::new(AssetId::new(1), "USD", "$", 2))
            .await
            .unwrap();
        let deposit = TransferBuilder::new()
            .transfer(
                AccountId::new(99),
                AccountId::new(1),
                money(AssetId::new(1), 100),
            )
            .build()
            .unwrap();
        ledger.commit(deposit).await.unwrap();
        ledger
    }

    fn pay_transfer() -> Transfer {
        TransferBuilder::new()
            .transfer(
                AccountId::new(1),
                AccountId::new(2),
                money(AssetId::new(1), 40),
            )
            .build()
            .unwrap()
    }

    /// A commit spends the payer's posting and credits the payee atomically.
    #[tokio::test]
    async fn commit_moves_value() {
        let ledger = funded_ledger().await;
        ledger.commit(pay_transfer()).await.unwrap();
        assert_eq!(
            ledger
                .balance(&AccountId::new(2), &AssetId::new(1))
                .await
                .unwrap()
                .minor_units(),
            40
        );
        assert_eq!(
            ledger
                .balance(&AccountId::new(1), &AssetId::new(1))
                .await
                .unwrap()
                .minor_units(),
            60
        );
    }

    /// A commit into a frozen payer is rejected atomically, and nothing moves.
    #[tokio::test]
    async fn commit_into_frozen_account_is_rejected() {
        let ledger = funded_ledger().await;
        ledger.freeze(&AccountId::new(1)).await.unwrap();
        let err = ledger.commit(pay_transfer()).await.unwrap_err();
        assert!(matches!(
            err,
            LedgerError::Validation(ValidationError::AccountFrozen(_))
        ));
        assert_eq!(
            ledger
                .balance(&AccountId::new(1), &AssetId::new(1))
                .await
                .unwrap()
                .minor_units(),
            100
        );
    }
}
