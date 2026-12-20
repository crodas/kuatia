//! Pure intent resolution: turn a [`Transfer`] (movements) into a concrete
//! [`Envelope`] (postings to consume and create).
//!
//! Resolution is two passes, both sans-IO and deterministic:
//!
//! 1. [`draft_movements`] turns each movement into a credit leg on its
//!    destination, and aggregates the net debit on each source and the net
//!    credit on each destination. It tells the async layer exactly which
//!    postings to load and which accounts to fetch.
//! 2. [`resolve_envelope`] covers each of those nets from the legs the account
//!    already holds.
//!
//! A bound is a rule about which legs an entry may create, and resolution is
//! where that rule is carried out:
//!
//! | Account | Covers a net debit by | Covers a net credit by |
//! |---|---|---|
//! | [`Account::forbids_overdraft`] | consuming its credit legs, or failing | taking a credit leg |
//! | [`Account::forbids_surplus`] | taking a debit leg | consuming its debit legs, or failing |
//! | neither | consuming its credit legs, then minting the shortfall | taking a credit leg |
//!
//! The two covered rows are the same walk over opposite legs, so one function
//! runs both. An account proves what it owes from what it holds, and the
//! claiming delete inside the commit transaction proves it held it. So no
//! balance read enforces either bound.
//!
//! The async ledger loads state; this module decides. Here a test reaches every
//! branch with no store at all.

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::sync::Arc;

use kuatia_types::internals;
use kuatia_types::internals::{Cent, OverflowError};
use kuatia_types::{
    Account, AccountId, Amount, AmountError, Asset, AssetId, Direction, Envelope, EnvelopeBuilder,
    NewPosting, Posting, PostingId, Transfer,
};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// The legs an account holds do not cover what the entry asks of it.
///
/// A caller names an amount, not the postings to consume. Selection picks them,
/// and an account that cannot create the leg it would need fails with this. A
/// floored account short of credit legs cannot pay, and a ceiling account short
/// of debit legs cannot absorb a credit. Selection has this one failure mode,
/// so it is a struct and not an enum; overflow is reported separately by
/// [`ResolveError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsufficientFunds {
    /// What the eligible legs came to. Carries the asset, so the pair below
    /// names a quantity rather than two bare numbers.
    pub available: Amount,
    /// What the entry asked of the account, in the same asset.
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
    /// Posting selection failed: the account does not hold enough of the leg
    /// it must consume, and it may not create the leg that would cover the
    /// rest.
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

/// A positive net amount owed on one side of one (account, asset). Pass 2 must
/// cover it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leg {
    /// The account (subaccount) the net falls on.
    pub account: AccountId,
    /// The positive amount owed, with the asset it is owed in.
    pub amount: Amount,
}

impl Leg {
    /// The asset owed, which is what the available-postings map is keyed by.
    pub fn asset(&self) -> AssetId {
        self.amount.asset_id()
    }
}

/// Output of resolution pass 1: the credit legs that movements ask for, plus
/// the nets that still need covering on each side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovementDraft {
    /// One credit leg per movement, carrying the payer. Pass 2 drops the ones
    /// owned by an account that may create no credit leg, and covers that
    /// account from `credits` instead.
    pub creates: Vec<NewPosting>,
    /// Positive net debits, one per (account, asset).
    pub debits: Vec<Leg>,
    /// Positive net credits, one per (account, asset).
    pub credits: Vec<Leg>,
}

/// Pass 1: for each movement draft a credit leg on its destination, and
/// accumulate the net debit on its source and the net credit on its
/// destination. The nets are returned in a deterministic (account, asset)
/// order so golden vectors are stable regardless of `HashMap` iteration order.
pub fn draft_movements(transfer: &Transfer) -> Result<MovementDraft, AmountError> {
    let mut creates: Vec<NewPosting> = Vec::new();
    let mut net_debits: HashMap<(AccountId, AssetId), Amount> = HashMap::new();
    let mut net_credits: HashMap<(AccountId, AssetId), Amount> = HashMap::new();

    for m in &transfer.movements {
        let payer = if m.from != m.to { Some(m.from) } else { None };
        creates.push(NewPosting {
            owner: m.to,
            amount: m.amount.clone(),
            payer,
        });
        accumulate(&mut net_debits, m.from, &m.amount)?;
        accumulate(&mut net_credits, m.to, &m.amount)?;
    }

    Ok(MovementDraft {
        creates,
        debits: into_legs(net_debits),
        credits: into_legs(net_credits),
    })
}

/// Add `amount` to the running net of `(account, asset)`.
///
/// Summing amounts rather than values makes the per-asset key a redundant check
/// instead of the only one: a key that lost its asset leg would fail here rather
/// than net two assets together.
fn accumulate(
    nets: &mut HashMap<(AccountId, AssetId), Amount>,
    account: AccountId,
    amount: &Amount,
) -> Result<(), AmountError> {
    let key = (account, amount.asset_id());
    let running = match nets.remove(&key) {
        Some(sum) => sum.checked_net(amount)?,
        None => amount.clone(),
    };
    nets.insert(key, running);
    Ok(())
}

fn into_legs(nets: HashMap<(AccountId, AssetId), Amount>) -> Vec<Leg> {
    let mut legs: Vec<Leg> = nets
        .into_iter()
        .filter(|(_, amount)| !amount.is_zero())
        .map(|((account, _), amount)| Leg { account, amount })
        .collect();
    legs.sort_by_key(|l| (l.account, l.asset()));
    legs
}

// ---------------------------------------------------------------------------
// Pass 2: resolve
// ---------------------------------------------------------------------------

/// Pre-loaded state for resolution pass 2. The async layer gathers `available`
/// and `accounts` for the legs produced by [`draft_movements`]; this pass is
/// pure.
pub struct ResolveInput<'a> {
    /// The transfer to resolve (for its book and metadata).
    pub transfer: &'a Transfer,
    /// Pass 1 output. Consumed here: its `creates` seed the envelope and its
    /// nets drive selection.
    pub draft: MovementDraft,
    /// Live postings available for the (account, asset) of each net. Selection
    /// filters them by the side it may consume, so one entry serves either
    /// side. An absent or empty entry means nothing to draw on.
    pub available: &'a HashMap<(AccountId, AssetId), Vec<Posting>>,
    /// The accounts the nets fall on, keyed by id. The flags of each one decide
    /// which leg it may create, read through [`Account::forbids_overdraft`] and
    /// [`Account::forbids_surplus`], the same accessors validation reads, so
    /// resolve and validate cannot disagree. An absent account counts as one
    /// that forbids overdraft, so an unknown account never mints value.
    pub accounts: &'a HashMap<AccountId, Account>,
}

/// Pass 2: cover each net from the legs its account already holds.
///
/// An account proves what it owes from what it holds. A floored account
/// consumes its credit legs largest-first and takes back the change, and it
/// fails with [`InsufficientFunds`] when they do not cover the debit. A ceiling
/// account does the same over its debit legs when it is credited, because a
/// credit to it cancels value it issued rather than creating a position. An
/// account with neither bound consumes its credit legs too, and mints one debit
/// leg for whatever they leave uncovered.
///
/// Returns the concrete envelope with no account snapshots pinned, because the
/// caller pins them.
pub fn resolve_envelope(input: ResolveInput<'_>) -> Result<Envelope, ResolveError> {
    let ResolveInput {
        transfer,
        draft,
        available,
        accounts,
    } = input;
    let MovementDraft {
        creates,
        debits,
        credits,
    } = draft;
    let mut consumes: Vec<PostingId> = Vec::new();

    // A destination that may create no credit leg is covered from `credits`
    // below instead, so its drafted legs are dropped here.
    let mut creates: Vec<NewPosting> = creates
        .into_iter()
        .filter(|np| !forbids_surplus(accounts, &np.owner))
        .collect();

    for debit in &debits {
        let live = live_of(available, debit);
        if forbids_surplus(accounts, &debit.account) {
            // The mirror of the floor: a ceiling account owes its debits by
            // taking the leg it is allowed to create, and never by selection.
            creates.push(NewPosting::new(
                debit.account,
                debit.amount.clone().into_debit(),
            ));
            continue;
        }
        cover_from_live(
            debit,
            live,
            side_to_consume(accounts, &debit.account),
            mints(accounts, &debit.account),
            &mut consumes,
            &mut creates,
        )?;
    }

    for credit in &credits {
        if !forbids_surplus(accounts, &credit.account) {
            continue;
        }
        let live = live_of(available, credit);
        cover_from_live(
            credit,
            live,
            side_to_consume(accounts, &credit.account),
            false,
            &mut consumes,
            &mut creates,
        )?;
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

/// Cover `leg` by consuming the live postings of `take` side, largest-first.
///
/// The change returns on that same side, because the account gets back the part
/// of its own leg that the net did not need. When the legs fall short, `mint`
/// decides the outcome: an account with no bound creates one leg of the
/// opposite side for the remainder, and a bounded account fails.
///
/// Selection works in values rather than amounts: the key already fixed one
/// asset for this whole pass, and a greedy walk needs an ordering, which two
/// assets have no answer for.
fn cover_from_live(
    leg: &Leg,
    live: &[Posting],
    take: Direction,
    mint: bool,
    consumes: &mut Vec<PostingId>,
    creates: &mut Vec<NewPosting>,
) -> Result<(), ResolveError> {
    let owed = internals::magnitude(&leg.amount);
    let asset = leg.amount.asset();

    let mut candidates: Vec<&Posting> = live.iter().filter(|p| p.direction() == take).collect();
    let total = Cent::checked_sum(candidates.iter().map(|p| internals::magnitude(&p.amount)))?;
    if total < owed && !mint {
        return Err(ResolveError::Selection(InsufficientFunds {
            available: internals::directed(Arc::clone(asset), take, total),
            requested: leg.amount.clone().into_direction(take),
        }));
    }

    // Take them largest-first to minimise the number consumed, and therefore
    // the change created, summing as we go so the walk stops once covered.
    candidates.sort_by_key(|p| std::cmp::Reverse(internals::magnitude(&p.amount)));
    let mut consumed = Cent::ZERO;
    for posting in candidates {
        if consumed >= owed {
            break;
        }
        consumes.push(posting.id);
        consumed = consumed.checked_add(internals::magnitude(&posting.amount))?;
    }

    push_remainder(leg.account, consumed, owed, take, asset, creates)
}

/// Create the one leg that squares `consumed` against `owed`.
///
/// A surplus returns as change on `take` side, and a shortfall is minted on the
/// opposite side. Exactly one of the two can be non-zero, and neither is when
/// the legs covered the net exactly. Change names its owner as its own payer,
/// so a turnover read can tell it from a leg the account issued.
fn push_remainder(
    account: AccountId,
    consumed: Cent,
    owed: Cent,
    take: Direction,
    asset: &Arc<Asset>,
    creates: &mut Vec<NewPosting>,
) -> Result<(), ResolveError> {
    if consumed >= owed {
        let change = consumed.checked_sub(owed)?;
        if change.is_positive() {
            // The owner is its own payer, which is what marks the leg as change.
            // A turnover read must tell it from a leg the account issued, and
            // the two are identical otherwise.
            creates.push(
                NewPosting::new(
                    account,
                    internals::directed(Arc::clone(asset), take, change),
                )
                .paid_by(account),
            );
        }
        return Ok(());
    }
    let shortfall = owed.checked_sub(consumed)?;
    creates.push(NewPosting::new(
        account,
        internals::directed(Arc::clone(asset), take.flip(), shortfall),
    ));
    Ok(())
}

fn live_of<'a>(
    available: &'a HashMap<(AccountId, AssetId), Vec<Posting>>,
    leg: &Leg,
) -> &'a [Posting] {
    available
        .get(&(leg.account, leg.asset()))
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn forbids_surplus(accounts: &HashMap<AccountId, Account>, id: &AccountId) -> bool {
    accounts.get(id).is_some_and(Account::forbids_surplus)
}

/// The side an account consumes to settle a net it may not create the leg for.
///
/// Stated once because the async layer narrows its live-posting read to this
/// side and selection filters the answer by it. Two copies of the rule that
/// drifted apart would narrow the read to a side selection never looks at, and
/// selection would then see an empty set and mint or refuse against legs the
/// account holds.
///
/// An account absent from the loaded set counts as one that forbids overdraft,
/// which is what every other read of a flag here does.
pub fn side_to_consume(accounts: &HashMap<AccountId, Account>, id: &AccountId) -> Direction {
    if forbids_surplus(accounts, id) {
        return Direction::Debit;
    }
    Direction::Credit
}

/// Whether this account may mint the leg that covers a shortfall. An account
/// absent from the loaded set counts as one that forbids overdraft, so a caller
/// that under-fetches gets [`InsufficientFunds`] and never minted value.
fn mints(accounts: &HashMap<AccountId, Account>, id: &AccountId) -> bool {
    accounts.get(id).is_some_and(|a| !a.forbids_overdraft())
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
        Amount: TryFrom<(V, Arc<Asset>)>,
        <Amount as TryFrom<(V, Arc<Asset>)>>::Error: std::fmt::Debug,
    {
        Amount::try_from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
            .expect("a non-negative test amount")
    }

    fn usd() -> AssetId {
        AssetId::new(1)
    }

    fn acct(id: i64) -> AccountId {
        AccountId::new(id)
    }

    /// A live posting of `value` pointing `direction`, owned by `owner`.
    fn leg(owner: AccountId, index: u16, direction: Direction, value: i64) -> Posting {
        Posting::new(
            PostingId {
                transfer: TransferId([index as u8; 32]),
                index,
            },
            owner,
            money(usd(), value).into_direction(direction),
        )
    }

    fn pay(from: AccountId, to: AccountId, amount: i64) -> Transfer {
        TransferBuilder::new()
            .transfer(from, to, money(usd(), Cent::from(amount)))
            .build()
            .unwrap()
    }

    fn accounts(list: impl IntoIterator<Item = Account>) -> HashMap<AccountId, Account> {
        list.into_iter().map(|a| (a.id, a)).collect()
    }

    fn floored(id: AccountId) -> Account {
        Account::debit_must_not_exceed_credit(id)
    }

    fn ceiling(id: AccountId) -> Account {
        Account::credit_must_not_exceed_debit(id)
    }

    fn unbounded(id: AccountId) -> Account {
        Account::new(id)
    }

    fn live(
        entries: impl IntoIterator<Item = (AccountId, Vec<Posting>)>,
    ) -> HashMap<(AccountId, AssetId), Vec<Posting>> {
        entries
            .into_iter()
            .map(|(id, postings)| ((id, usd()), postings))
            .collect()
    }

    fn resolve(
        transfer: &Transfer,
        available: &HashMap<(AccountId, AssetId), Vec<Posting>>,
        accounts: &HashMap<AccountId, Account>,
    ) -> Result<Envelope, ResolveError> {
        let draft = draft_movements(transfer).expect("a drafted movement converts");
        resolve_envelope(ResolveInput {
            transfer,
            draft,
            available,
            accounts,
        })
    }

    /// The signed sum of what an envelope creates less what it consumes, for
    /// one account. That is the balance the entry moves.
    fn delta(envelope: &Envelope, consumed: &[Posting], owner: AccountId) -> i128 {
        let created: i128 = envelope
            .creates()
            .iter()
            .filter(|np| np.owner == owner)
            .map(|np| internals::signed(&np.amount).minor_units())
            .sum();
        let spent: i128 = consumed
            .iter()
            .filter(|p| envelope.consumes().contains(&p.id) && p.owner == owner)
            .map(|p| internals::signed(&p.amount).minor_units())
            .sum();
        created - spent
    }

    /// Every envelope resolution builds must conserve value. Asked through the
    /// one check the commit path and the audit walk both use, so a resolution
    /// test cannot pass against a weaker rule than the ledger enforces.
    fn conserves(envelope: &Envelope, consumed: &[Posting]) -> bool {
        let held: Vec<Posting> = consumed
            .iter()
            .filter(|p| envelope.consumes().contains(&p.id))
            .cloned()
            .collect();
        crate::conservation::check(envelope, &held) == Ok(Vec::new())
    }

    // -- the floor -------------------------------------------------------

    #[test]
    fn a_floored_payer_spends_its_credit_legs_and_takes_the_change() {
        let held = vec![leg(acct(1), 0, Direction::Credit, 70)];
        let env = resolve(
            &pay(acct(1), acct(2), 50),
            &live([(acct(1), held.clone())]),
            &accounts([floored(acct(1)), unbounded(acct(2))]),
        )
        .expect("the credit legs cover the debit");

        assert_eq!(env.consumes(), &[held[0].id]);
        assert_eq!(delta(&env, &held, acct(1)), -50);
        assert_eq!(delta(&env, &held, acct(2)), 50);
        assert!(conserves(&env, &held));
        assert!(
            env.creates()
                .iter()
                .all(|np| np.owner != acct(1) || np.amount.direction().is_credit()),
            "a floored account creates no debit leg"
        );
    }

    #[test]
    fn a_floored_payer_short_of_credit_legs_is_refused() {
        let held = vec![leg(acct(1), 0, Direction::Credit, 30)];
        let err = resolve(
            &pay(acct(1), acct(2), 50),
            &live([(acct(1), held)]),
            &accounts([floored(acct(1)), unbounded(acct(2))]),
        )
        .expect_err("30 does not cover 50");

        let ResolveError::Selection(short) = err else {
            panic!("expected a selection failure, got {err:?}");
        };
        assert_eq!(short.available.minor_units(), 30);
        assert_eq!(short.requested.minor_units(), 50);
    }

    #[test]
    fn selection_takes_the_largest_legs_first() {
        let held = vec![
            leg(acct(1), 0, Direction::Credit, 10),
            leg(acct(1), 1, Direction::Credit, 60),
            leg(acct(1), 2, Direction::Credit, 25),
        ];
        let env = resolve(
            &pay(acct(1), acct(2), 50),
            &live([(acct(1), held.clone())]),
            &accounts([floored(acct(1)), unbounded(acct(2))]),
        )
        .expect("the legs cover the debit");

        assert_eq!(env.consumes(), &[held[1].id], "60 alone covers 50");
        assert_eq!(delta(&env, &held, acct(1)), -50);
    }

    #[test]
    fn an_account_missing_from_the_loaded_set_never_mints() {
        let err = resolve(
            &pay(acct(1), acct(2), 50),
            &HashMap::new(),
            &accounts([unbounded(acct(2))]),
        )
        .expect_err("an unknown account counts as floored");
        assert!(matches!(err, ResolveError::Selection(_)), "got {err:?}");
    }

    // -- the default account --------------------------------------------

    #[test]
    fn an_unbounded_payer_mints_the_whole_debit_when_it_holds_nothing() {
        let env = resolve(
            &pay(acct(99), acct(1), 500),
            &live([(acct(99), vec![])]),
            &accounts([unbounded(acct(99)), floored(acct(1))]),
        )
        .expect("a funding entry needs no legs");

        assert!(env.consumes().is_empty());
        assert_eq!(delta(&env, &[], acct(99)), -500);
        assert_eq!(delta(&env, &[], acct(1)), 500);
        assert!(conserves(&env, &[]));
    }

    #[test]
    fn an_unbounded_payer_spends_what_it_holds_and_mints_only_the_shortfall() {
        let held = vec![leg(acct(99), 0, Direction::Credit, 300)];
        let env = resolve(
            &pay(acct(99), acct(1), 500),
            &live([(acct(99), held.clone())]),
            &accounts([unbounded(acct(99)), floored(acct(1))]),
        )
        .expect("the shortfall is minted");

        assert_eq!(env.consumes(), &[held[0].id], "it nets its own legs down");
        assert_eq!(delta(&env, &held, acct(99)), -500);
        assert!(conserves(&env, &held));
        let minted: Vec<i128> = env
            .creates()
            .iter()
            .filter(|np| np.owner == acct(99))
            .map(|np| internals::signed(&np.amount).minor_units())
            .collect();
        assert_eq!(minted, vec![-200], "only the uncovered 200 is minted");
    }

    // -- the ceiling -----------------------------------------------------

    #[test]
    fn a_ceiling_account_absorbs_a_credit_by_spending_the_debit_legs_it_issued() {
        let issued = vec![leg(acct(99), 0, Direction::Debit, 1000)];
        let payer_held = vec![leg(acct(1), 1, Direction::Credit, 200)];
        let mut available = live([(acct(99), issued.clone())]);
        available.insert((acct(1), usd()), payer_held.clone());
        let consumed: Vec<Posting> = issued.iter().chain(payer_held.iter()).cloned().collect();

        let env = resolve(
            &pay(acct(1), acct(99), 200),
            &available,
            &accounts([floored(acct(1)), ceiling(acct(99))]),
        )
        .expect("the boundary holds 1000 of issuance");

        assert_eq!(delta(&env, &consumed, acct(99)), 200, "-1000 becomes -800");
        assert_eq!(delta(&env, &consumed, acct(1)), -200);
        assert!(conserves(&env, &consumed));
        assert!(
            env.creates()
                .iter()
                .all(|np| np.owner != acct(99) || np.amount.direction().is_debit()),
            "a ceiling account creates no credit leg"
        );
    }

    #[test]
    fn a_ceiling_account_refuses_a_credit_past_what_it_issued() {
        let issued = vec![leg(acct(99), 0, Direction::Debit, 1000)];
        let payer_held = vec![leg(acct(1), 1, Direction::Credit, 1200)];
        let mut available = live([(acct(99), issued)]);
        available.insert((acct(1), usd()), payer_held);

        let err = resolve(
            &pay(acct(1), acct(99), 1200),
            &available,
            &accounts([floored(acct(1)), ceiling(acct(99))]),
        )
        .expect_err("the boundary issued only 1000");

        let ResolveError::Selection(short) = err else {
            panic!("expected a selection failure, got {err:?}");
        };
        assert_eq!(short.available.minor_units(), 1000);
        assert_eq!(short.requested.minor_units(), 1200);
    }

    #[test]
    fn a_ceiling_account_takes_a_debit_leg_when_it_issues() {
        let env = resolve(
            &pay(acct(99), acct(1), 500),
            &HashMap::new(),
            &accounts([ceiling(acct(99)), floored(acct(1))]),
        )
        .expect("issuing reads no live set");

        assert!(env.consumes().is_empty(), "issuing consumes nothing");
        assert_eq!(delta(&env, &[], acct(99)), -500);
        assert!(conserves(&env, &[]));
    }

    // -- drafting --------------------------------------------------------

    #[test]
    fn a_draft_nets_both_sides_per_account_and_asset() {
        let transfer = TransferBuilder::new()
            .transfer(acct(1), acct(2), money(usd(), 50))
            .transfer(acct(1), acct(3), money(usd(), 30))
            .transfer(acct(4), acct(2), money(usd(), 20))
            .build()
            .unwrap();
        let draft = draft_movements(&transfer).expect("a drafted movement converts");

        assert_eq!(draft.creates.len(), 3, "one credit leg per movement");
        assert_eq!(draft.debits.len(), 2);
        assert_eq!(draft.debits[0].account, acct(1));
        assert_eq!(draft.debits[0].amount.minor_units(), 80, "50 and 30 net");
        assert_eq!(draft.credits.len(), 2, "accounts 2 and 3 are credited");
        let to_2 = draft
            .credits
            .iter()
            .find(|l| l.account == acct(2))
            .expect("account 2 is credited");
        assert_eq!(to_2.amount.minor_units(), 70, "50 and 20 net");
    }

    #[test]
    fn a_self_movement_has_no_payer_but_still_debits() {
        let draft =
            draft_movements(&pay(acct(1), acct(1), 50)).expect("a drafted movement converts");
        assert_eq!(draft.creates.len(), 1);
        assert!(draft.creates[0].payer.is_none());
        assert_eq!(draft.debits.len(), 1);
        assert_eq!(draft.debits[0].amount.minor_units(), 50);
    }
}
