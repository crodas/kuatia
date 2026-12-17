//! Pure intent resolution: turn a [`Transfer`] (movements) into a concrete
//! [`Envelope`] (postings to consume and create).
//!
//! Resolution is two passes, both sans-IO and deterministic:
//!
//! 1. [`draft_movements`] aggregates movements into output postings and
//!    per-(account, asset) net debits. It tells the async layer exactly which
//!    postings to load and which accounts to fetch.
//! 2. [`resolve_envelope`] mints the offset posting for a debit account that
//!    permits overdraft, and selects postings and computes change for one that
//!    forbids it. The [`Account::forbids_overdraft`] flag decides which, and
//!    validation reads the same accessor, so the two passes cannot disagree.
//!
//! The async ledger loads state; this module decides. The change branch and the
//! mint branch are the parts a property test is most worth on. Here a test
//! reaches them with no store at all.

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::sync::Arc;

use kuatia_types::internals;
use kuatia_types::internals::{Cent, OverflowError};
use kuatia_types::{
    Account, AccountId, Amount, AmountError, AssetId, Envelope, EnvelopeBuilder, NewPosting,
    Posting, PostingId, Side, Transfer,
};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Available postings do not cover a requested amount.
///
/// A caller names an amount, not the postings to consume. Selection picks them,
/// and an account that forbids overdraft and cannot cover the amount fails with
/// this. Selection has this one failure mode, so it is a struct and not an
/// enum; overflow is reported separately by [`ResolveError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsufficientFunds {
    /// What the eligible postings came to. Carries the asset, so the pair below
    /// names a quantity rather than two bare numbers.
    pub available: Amount,
    /// What the caller asked for, in the same asset.
    pub requested: Amount,
}

impl fmt::Display for InsufficientFunds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "insufficient funds: available {}, requested {}",
            self.available, self.requested
        )
    }
}

impl Error for InsufficientFunds {}

/// Failure from resolution pass 2 ([`resolve_envelope`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// Posting selection failed: insufficient funds for a non-overdraft
    /// account.
    Selection(InsufficientFunds),
    /// Monetary arithmetic overflowed on change or on a shortfall.
    Overflow,
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Selection(e) => write!(f, "selection: {e}"),
            Self::Overflow => write!(f, "monetary amount overflow"),
        }
    }
}

impl Error for ResolveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Selection(e) => Some(e),
            Self::Overflow => None,
        }
    }
}

impl From<OverflowError> for ResolveError {
    fn from(_: OverflowError) -> Self {
        Self::Overflow
    }
}

// ---------------------------------------------------------------------------
// Pass 1: draft
// ---------------------------------------------------------------------------

/// A positive net debit on one (account, asset). Pass 2 must cover it with
/// selected postings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Debit {
    /// The account (subaccount) to debit.
    pub account: AccountId,
    /// The positive amount owed, with the asset it is owed in.
    pub amount: Amount,
}

impl Debit {
    /// The asset owed, which is what the available-postings map is keyed by.
    pub fn asset(&self) -> AssetId {
        self.amount.asset_id()
    }
}

/// Output of resolution pass 1: postings credited straight from movements, plus
/// the debits that still require posting selection in pass 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovementDraft {
    /// Postings credited to movement destinations.
    pub creates: Vec<NewPosting>,
    /// Positive net debits, one per (account, asset), each in need of
    /// selection.
    pub debits: Vec<Debit>,
}

/// Pass 1: for each movement create an output posting on its destination and
/// accumulate the net debit on its source. Debits are returned in a
/// deterministic (account, asset) order so golden vectors are stable regardless
/// of `HashMap` iteration order.
pub fn draft_movements(transfer: &Transfer) -> Result<MovementDraft, AmountError> {
    let mut creates: Vec<NewPosting> = Vec::new();
    let mut net_debits: HashMap<(AccountId, AssetId), Amount> = HashMap::new();

    for m in &transfer.movements {
        let payer = if m.from != m.to { Some(m.from) } else { None };
        creates.push(NewPosting {
            owner: m.to,
            side: Side::Credit,
            amount: m.amount.clone(),
            payer,
        });
        // Summing amounts rather than values makes the per-asset key a
        // redundant check instead of the only one: a key that lost its asset
        // leg would now fail here rather than net two assets together.
        let running = match net_debits.remove(&(m.from, m.amount.asset_id())) {
            Some(sum) => sum.checked_add(&m.amount)?,
            None => m.amount.clone(),
        };
        net_debits.insert((m.from, m.amount.asset_id()), running);
    }

    let mut debits: Vec<Debit> = net_debits
        .into_iter()
        .filter(|(_, amount)| amount.is_positive())
        .map(|((account, _), amount)| Debit { account, amount })
        .collect();
    debits.sort_by_key(|d| (d.account, d.asset()));

    Ok(MovementDraft { creates, debits })
}

// ---------------------------------------------------------------------------
// Pass 2: resolve
// ---------------------------------------------------------------------------

/// Pre-loaded state for resolution pass 2. The async layer gathers `available`
/// and `accounts` for the debits produced by [`draft_movements`]; this pass is
/// pure.
pub struct ResolveInput<'a> {
    /// The transfer to resolve (for its book and metadata).
    pub transfer: &'a Transfer,
    /// Pass 1 output. Consumed here: its `creates` seed the envelope and its
    /// `debits` drive selection.
    pub draft: MovementDraft,
    /// Active postings available for the (account, asset) of each debit. An
    /// absent or empty entry means no positive postings to draw on. A debit
    /// account that permits overdraft needs no entry at all.
    pub available: &'a HashMap<(AccountId, AssetId), Vec<Posting>>,
    /// The debit accounts, keyed by id. The flag of each one decides whether it
    /// mints its offset posting or selects from `available`. It is read through
    /// [`Account::forbids_overdraft`], the same accessor validation reads, so
    /// resolve and validate cannot disagree. An absent account counts as one
    /// that forbids overdraft, so an unknown account never mints value.
    pub accounts: &'a HashMap<AccountId, Account>,
}

/// Pass 2: turn each debit into the postings that pay it.
///
/// Selection exists to prove that an account holds what it owes. An account
/// that permits overdraft has nothing to prove, so it mints the negative
/// counterpart of the whole debit and consumes nothing, and the envelope then
/// conserves value as zero against zero. An account that forbids overdraft
/// selects its positive postings largest-first and takes back the change, and
/// it fails with [`InsufficientFunds`] when they do not cover the debit.
///
/// The floor itself is enforced later, in validation and again inside the
/// commit transaction. Returns the concrete envelope with no account snapshots
/// pinned, because the caller pins them.
pub fn resolve_envelope(input: ResolveInput<'_>) -> Result<Envelope, ResolveError> {
    let ResolveInput {
        transfer,
        draft,
        available,
        accounts,
    } = input;
    let MovementDraft {
        mut creates,
        debits,
    } = draft;
    let mut consumes: Vec<PostingId> = Vec::new();

    for debit in &debits {
        // Selection works in values rather than amounts: the key already fixed
        // one asset for this whole pass, and a greedy walk needs an ordering,
        // which two assets have no answer for.
        let owed = internals::cent(&debit.amount);
        let asset = debit.amount.asset();

        let permits_overdraft = accounts
            .get(&debit.account)
            .is_some_and(|a| !a.forbids_overdraft());
        if permits_overdraft {
            creates.push(NewPosting::new(
                debit.account,
                Side::Debit,
                debit.amount.clone(),
            ));
            continue;
        }

        let avail: &[Posting] = available
            .get(&(debit.account, debit.asset()))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let total_positive = Cent::checked_sum(
            avail
                .iter()
                .filter(|p| p.side.is_credit())
                .map(|p| internals::cent(&p.amount)),
        )?;
        if total_positive < owed {
            return Err(ResolveError::Selection(InsufficientFunds {
                available: Amount::from((total_positive, Arc::clone(asset))),
                requested: debit.amount.clone(),
            }));
        }

        // Enough positive postings: greedily take them largest-first to
        // minimise the number consumed (and therefore the change postings
        // created), summing as we go so we stop once the debit is covered.
        let mut candidates: Vec<&Posting> = avail.iter().filter(|p| p.side.is_credit()).collect();
        candidates.sort_by_key(|p| std::cmp::Reverse(internals::cent(&p.amount)));

        let mut consumed_sum = Cent::ZERO;
        for posting in candidates {
            consumes.push(posting.id);
            consumed_sum = consumed_sum.checked_add(internals::cent(&posting.amount))?;
            if consumed_sum >= owed {
                break;
            }
        }

        let change = consumed_sum.checked_sub(owed)?;
        if change.is_positive() {
            creates.push(NewPosting::new(
                debit.account,
                Side::Credit,
                Amount::from((change, asset)),
            ));
        }
    }

    let mut envelope = EnvelopeBuilder::new()
        .consumes(consumes)
        .creates(creates)
        .book(transfer.book)
        .metadata(transfer.metadata.clone());
    if let Some(value_date) = transfer.value_date {
        envelope = envelope.value_date(value_date);
    }
    Ok(envelope.build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_types::*;
    use std::sync::Arc;

    /// An amount of `asset` in minor units. An amount compares by asset id, so
    /// a row built here is equivalent to one read back from a registry.
    fn money<V>(asset: AssetId, value: V) -> Amount
    where
        Amount: From<(V, Arc<Asset>)>,
    {
        Amount::from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
    }

    fn acct(id: i64) -> AccountId {
        AccountId::new(id)
    }

    fn posting(owner: AccountId, index: u16, value: i64) -> Posting {
        Posting::from_signed(
            PostingId {
                transfer: TransferId([index as u8; 32]),
                index,
            },
            owner,
            &money(AssetId::new(1), value),
        )
        .expect("a test value fits the backing")
    }

    fn pay(from: AccountId, to: AccountId, amount: i64) -> Transfer {
        TransferBuilder::new()
            .transfer(from, to, money(AssetId::new(1), Cent::from(amount)))
            .build()
            .unwrap()
    }

    fn accounts(list: impl IntoIterator<Item = Account>) -> HashMap<AccountId, Account> {
        list.into_iter().map(|a| (a.id, a)).collect()
    }

    /// An account that forbids overdraft (carries
    /// `DEBIT_MUST_NOT_EXCEED_CREDIT`).
    fn no_overdraft(id: AccountId) -> Account {
        Account::debit_must_not_exceed_credit(id)
    }

    #[test]
    fn draft_aggregates_net_debit_and_output() {
        let draft = draft_movements(&pay(acct(1), acct(2), 100)).unwrap();
        assert_eq!(draft.creates.len(), 1);
        assert_eq!(draft.creates[0].owner, acct(2));
        assert_eq!(draft.creates[0].amount.minor_units(), 100);
        assert_eq!(draft.creates[0].payer, Some(acct(1)));
        assert_eq!(
            draft.debits,
            vec![Debit {
                account: acct(1),
                amount: money(AssetId::new(1), 100),
            }]
        );
    }

    #[test]
    fn self_movement_has_no_payer_but_still_debits() {
        // from == to: the created posting carries no payer, but the source still
        // owes its own net debit (the credit is a separate created posting, not
        // an offset), so a debit is produced.
        let draft = draft_movements(&pay(acct(1), acct(1), 100)).unwrap();
        assert_eq!(draft.creates[0].payer, None);
        assert_eq!(
            draft.debits,
            vec![Debit {
                account: acct(1),
                amount: money(AssetId::new(1), 100),
            }]
        );
    }

    #[test]
    fn exact_funds_no_change() {
        let transfer = pay(acct(1), acct(2), 100);
        let draft = draft_movements(&transfer).unwrap();
        let available = HashMap::from([(
            (acct(1), AssetId::new(1)),
            vec![posting(acct(1), 0, 60), posting(acct(1), 1, 40)],
        )]);
        let accounts = accounts([no_overdraft(acct(1))]);
        let env = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap();
        assert_eq!(env.consumes().len(), 2);
        // Only the destination posting is created, with no change.
        assert_eq!(env.creates().len(), 1);
        assert_eq!(env.creates()[0].owner, acct(2));
    }

    #[test]
    fn overpay_creates_change_posting() {
        let transfer = pay(acct(1), acct(2), 30);
        let draft = draft_movements(&transfer).unwrap();
        let available =
            HashMap::from([((acct(1), AssetId::new(1)), vec![posting(acct(1), 0, 100)])]);
        let accounts = accounts([no_overdraft(acct(1))]);
        let env = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap();
        assert_eq!(env.consumes().len(), 1);
        // Destination posting + a change posting back to the payer.
        let change: Vec<_> = env
            .creates()
            .iter()
            .filter(|p| p.owner == acct(1))
            .collect();
        assert_eq!(change.len(), 1);
        assert_eq!(change[0].amount.minor_units(), 70);
    }

    #[test]
    fn selects_largest_first_to_minimise_consumed() {
        // With 10, 90 and 50 available, a debit of 80 is covered by the single
        // 90 posting rather than several smaller ones: one consumed, 10 change.
        let transfer = pay(acct(1), acct(2), 80);
        let draft = draft_movements(&transfer).unwrap();
        let available = HashMap::from([(
            (acct(1), AssetId::new(1)),
            vec![
                posting(acct(1), 0, 10),
                posting(acct(1), 1, 90),
                posting(acct(1), 2, 50),
            ],
        )]);
        let accounts = accounts([no_overdraft(acct(1))]);
        let env = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap();
        assert_eq!(env.consumes().len(), 1);
        let change: Vec<_> = env
            .creates()
            .iter()
            .filter(|p| p.owner == acct(1))
            .collect();
        assert_eq!(change.len(), 1);
        assert_eq!(change[0].amount.minor_units(), 10);
    }

    #[test]
    fn insufficient_funds_without_overdraft_fails() {
        let transfer = pay(acct(1), acct(2), 100);
        let draft = draft_movements(&transfer).unwrap();
        let available =
            HashMap::from([((acct(1), AssetId::new(1)), vec![posting(acct(1), 0, 40)])]);
        let accounts = accounts([no_overdraft(acct(1))]);
        let err = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap_err();
        assert_eq!(
            err,
            ResolveError::Selection(InsufficientFunds {
                available: money(AssetId::new(1), 40),
                requested: money(AssetId::new(1), 100),
            })
        );
    }

    #[test]
    fn missing_account_is_treated_as_no_overdraft() {
        let transfer = pay(acct(1), acct(2), 100);
        let draft = draft_movements(&transfer).unwrap();
        let available = HashMap::new();
        // The payer account is absent from the map, so it must be treated as
        // forbidding overdraft.
        let accounts = accounts([]);
        let err = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap_err();
        assert_eq!(
            err,
            ResolveError::Selection(InsufficientFunds {
                available: money(AssetId::new(1), Cent::ZERO),
                requested: money(AssetId::new(1), 100),
            })
        );
    }

    #[test]
    fn an_overdraft_account_mints_the_whole_debit_and_keeps_its_postings() {
        let transfer = pay(acct(1), acct(2), 100);
        let draft = draft_movements(&transfer).unwrap();
        let available =
            HashMap::from([((acct(1), AssetId::new(1)), vec![posting(acct(1), 0, 30)])]);
        let accounts = accounts([Account::new(acct(1))]);
        let env = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap();
        // The payer proves nothing, so its 30 posting survives untouched.
        assert!(env.consumes().is_empty());
        let offset: Vec<_> = env
            .creates()
            .iter()
            .filter(|p| p.owner == acct(1))
            .collect();
        assert_eq!(offset.len(), 1);
        assert_eq!(offset[0].side, Side::Debit);
        assert_eq!(offset[0].amount.minor_units(), 100);
    }

    #[test]
    fn an_overdraft_account_needs_no_postings_at_all() {
        let transfer = pay(acct(1), acct(2), 100);
        let draft = draft_movements(&transfer).unwrap();
        let available = HashMap::new();
        let accounts = accounts([Account::new(acct(1))]);
        let env = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap();
        assert!(env.consumes().is_empty());
        let offset = env
            .creates()
            .iter()
            .find(|p| p.owner == acct(1))
            .expect("the payer takes the minted leg");
        assert_eq!(offset.side, Side::Debit);
        assert_eq!(offset.amount.minor_units(), 100);
    }

    /// The two sides of an envelope stay zero against zero for a minted entry,
    /// and the gross pair reports the 100 that actually moved.
    #[test]
    fn a_minted_envelope_nets_to_zero_but_grosses_a_hundred() {
        let transfer = pay(acct(1), acct(2), 100);
        let draft = draft_movements(&transfer).unwrap();
        let available = HashMap::new();
        let accounts = accounts([Account::new(acct(1))]);
        let env = resolve_envelope(ResolveInput {
            transfer: &transfer,
            draft,
            available: &available,
            accounts: &accounts,
        })
        .unwrap();
        let created: i128 = env.creates().iter().map(|p| p.signed().minor_units()).sum();
        assert!(env.consumes().is_empty());
        assert_eq!(created, 0);

        let deltas = crate::totals::account_deltas(&env, &[]).unwrap();
        let gross = crate::totals::gross_totals(&deltas).unwrap();
        let totals = &gross[&AssetId::new(1)];
        assert_eq!(totals.debit.minor_units(), 100);
        assert_eq!(totals.credit.minor_units(), 100);
    }
}
