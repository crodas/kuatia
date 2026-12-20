//! Property tests over the pure core.
//!
//! `kuatia-core` is deterministic and does no IO, so a property holds over a
//! generated range as cheaply as a single case holds over one example. The
//! branches here are the ones `posting_resolution.rs` flags as
//! the most worth it: the greedy selection, and the content address.

#![allow(missing_docs)]

use std::collections::HashMap;
use std::sync::Arc;

use kuatia_core::{
    Account, AccountId, Amount, Asset, AssetId, Direction, MovementDraft, NewPosting, Posting,
    PostingId, ResolveError, ResolveInput, Transfer, TransferBuilder, TransferId, allocate,
    draft_movements, hash::envelope_id, internals, resolve_envelope, validate_and_plan,
};
use proptest::prelude::*;

const PAYER: i64 = 1;
const PAYEE: i64 = 2;

fn usd() -> Arc<Asset> {
    Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2))
}

fn money(value: i64) -> Amount {
    Amount::try_from((value, usd())).expect("a non-negative test amount")
}

/// A live credit posting of `value`, numbered so two postings of one set never
/// share an id.
fn credit(index: u16, value: i64) -> Posting {
    Posting::new(
        PostingId {
            transfer: TransferId([0x22; 32]),
            index,
        },
        AccountId::new(PAYER),
        money(value),
    )
}

/// The payer forbids overdraft, so it must prove it holds what it owes and
/// selection reads its live set.
fn floored_payer() -> HashMap<AccountId, Account> {
    let mut accounts = HashMap::new();
    accounts.insert(
        AccountId::new(PAYER),
        Account::debit_must_not_exceed_credit(AccountId::new(PAYER)),
    );
    accounts
}

fn payment(amount: i64) -> Transfer {
    TransferBuilder::new()
        .transfer(PAYER, PAYEE, money(amount))
        .build()
        .expect("a positive amount builds")
}

fn resolve(transfer: &Transfer, live: &[Posting]) -> Result<kuatia_core::Envelope, ResolveError> {
    let draft = draft_movements(transfer).expect("a drafted movement converts");
    let mut available: HashMap<(AccountId, AssetId), Vec<Posting>> = HashMap::new();
    available.insert((AccountId::new(PAYER), AssetId::new(1)), live.to_vec());
    let accounts = floored_payer();
    resolve_envelope(ResolveInput {
        transfer,
        draft,
        available: &available,
        accounts: &accounts,
    })
}

/// Whether an envelope conserves value, asked through the one check the commit
/// path and the audit walk both use. A property test that folded its own sum
/// could pass against a weaker rule than the ledger enforces.
fn conserves(envelope: &kuatia_core::Envelope, consumed: &[Posting]) -> bool {
    kuatia_core::conservation::check(envelope, consumed) == Ok(Vec::new())
}

proptest! {
    /// A debit inside what the live set holds is covered exactly: the consumed
    /// postings cover it, the change is never negative, and the envelope
    /// conserves value.
    #[test]
    fn a_debit_within_the_live_set_is_covered_exactly(
        values in prop::collection::vec(1i64..1_000_000, 1..24),
        fraction in 1u32..=100,
    ) {
        let live: Vec<Posting> = values
            .iter()
            .enumerate()
            .map(|(i, v)| credit(i as u16, *v))
            .collect();
        let held: i64 = values.iter().sum();
        let want = (held as i128 * fraction as i128 / 100).max(1) as i64;

        let transfer = payment(want);
        let envelope = resolve(&transfer, &live).expect("a covered debit resolves");

        let consumed: Vec<Posting> = envelope
            .consumes()
            .iter()
            .map(|id| {
                live.iter()
                    .find(|p| p.id == *id)
                    .expect("resolve consumed a posting it was given")
                    .clone()
            })
            .collect();
        let taken: i64 = consumed.iter().map(|p| p.amount.minor_units() as i64).sum();

        prop_assert!(taken >= want, "the selection took {taken} for a debit of {want}");
        for created in envelope.creates() {
            prop_assert!(
                created.amount.minor_units() >= 0,
                "a created magnitude is never negative"
            );
        }
        prop_assert!(conserves(&envelope, &consumed), "the envelope conserves value");
    }

    /// A debit above what the live set holds is refused, and the refusal names
    /// the shortfall rather than approximating it.
    #[test]
    fn a_debit_above_the_live_set_is_refused(
        values in prop::collection::vec(1i64..1_000_000, 1..24),
        excess in 1i64..1_000_000,
    ) {
        let live: Vec<Posting> = values
            .iter()
            .enumerate()
            .map(|(i, v)| credit(i as u16, *v))
            .collect();
        let held: i64 = values.iter().sum();

        let transfer = payment(held + excess);
        match resolve(&transfer, &live) {
            Err(ResolveError::Selection(short)) => {
                prop_assert_eq!(short.available.minor_units(), held as i128);
                prop_assert_eq!(short.requested.minor_units(), (held + excess) as i128);
            }
            other => prop_assert!(false, "expected InsufficientFunds, got {other:?}"),
        }
    }

    /// An empty live set covers no debit at all. The account forbids overdraft,
    /// so it must not mint the offset an unbounded account would.
    #[test]
    fn an_empty_live_set_covers_nothing(want in 1i64..1_000_000) {
        let transfer = payment(want);
        prop_assert!(matches!(
            resolve(&transfer, &[]),
            Err(ResolveError::Selection(_))
        ));
    }

    /// Whatever resolve produces, validation accepts. The two run in sequence
    /// on every commit, so a disagreement between them is a commit that cannot
    /// happen and an error the caller cannot act on.
    #[test]
    fn what_resolve_produces_validation_accepts(
        values in prop::collection::vec(1i64..1_000_000, 1..24),
        fraction in 1u32..=100,
    ) {
        let live: Vec<Posting> = values
            .iter()
            .enumerate()
            .map(|(i, v)| credit(i as u16, *v))
            .collect();
        let held: i64 = values.iter().sum();
        let want = (held as i128 * fraction as i128 / 100).max(1) as i64;

        let transfer = payment(want);
        let envelope = resolve(&transfer, &live).expect("a covered debit resolves");

        let mut accounts = floored_payer();
        accounts.insert(AccountId::new(PAYEE), Account::new(AccountId::new(PAYEE)));
        let mut balances = HashMap::new();
        balances.insert(
            (AccountId::new(PAYER), AssetId::new(1)),
            internals::signed(&money(held)),
        );

        let consumed: Vec<Posting> = envelope
            .consumes()
            .iter()
            .map(|id| {
                live.iter()
                    .find(|p| p.id == *id)
                    .expect("resolve consumed a posting it was given")
                    .clone()
            })
            .collect();

        let plan = validate_and_plan(kuatia_core::PlanInput {
            envelope: &envelope,
            consumed_postings: &consumed,
            accounts: &accounts,
            book: None,
        });
        prop_assert!(plan.is_ok(), "validation refused a resolved envelope: {plan:?}");
    }

    /// Two transfers that differ in their amount hash differently. One golden
    /// vector freezes one preimage; the content-address claim is that every
    /// distinct intent gets a distinct id.
    #[test]
    fn a_different_amount_gives_a_different_id(a in 1i64..1_000_000, b in 1i64..1_000_000) {
        prop_assume!(a != b);
        let left = resolve(&payment(a), &[credit(0, 1_000_000_000)]).expect("resolves");
        let right = resolve(&payment(b), &[credit(0, 1_000_000_000)]).expect("resolves");
        prop_assert_ne!(envelope_id(&left), envelope_id(&right));
    }

    /// Two transfers that differ only in their reference hash differently. The
    /// reference lives in the metadata, which is in the preimage, so a caller
    /// can send the same amount twice and get two entries.
    #[test]
    fn a_different_reference_gives_a_different_id(
        amount in 1i64..1_000_000,
        left_ref in "[a-z]{1,16}",
        right_ref in "[a-z]{1,16}",
    ) {
        prop_assume!(left_ref != right_ref);
        let build = |reference: &str| {
            TransferBuilder::new()
                .transfer(PAYER, PAYEE, money(amount))
                .reference(reference)
                .build()
                .expect("a positive amount builds")
        };
        let live = [credit(0, 1_000_000_000)];
        let left = resolve(&build(&left_ref), &live).expect("resolves");
        let right = resolve(&build(&right_ref), &live).expect("resolves");
        prop_assert_ne!(envelope_id(&left), envelope_id(&right));
    }

    /// The same intent always hashes to the same id. That is what makes a
    /// replay idempotent, and it is the half of the claim the test above does
    /// not cover.
    #[test]
    fn the_same_intent_gives_the_same_id(amount in 1i64..1_000_000) {
        let live = [credit(0, 1_000_000_000)];
        let left = resolve(&payment(amount), &live).expect("resolves");
        let right = resolve(&payment(amount), &live).expect("resolves");
        prop_assert_eq!(envelope_id(&left), envelope_id(&right));
    }

    /// A magnitude is never negative, whichever way the amount points. That is
    /// the invariant the whole directed model rests on, so it is asserted over
    /// both directions.
    #[test]
    fn a_magnitude_is_never_negative(value in 0i64..1_000_000) {
        let credit = NewPosting::new(AccountId::new(PAYEE), money(value));
        prop_assert!(credit.amount.minor_units() >= 0);
        prop_assert_eq!(credit.amount.direction(), Direction::Credit);

        let debit = NewPosting::new(AccountId::new(PAYEE), money(value).into_debit());
        prop_assert!(debit.amount.minor_units() >= 0);
    }

    /// A debit and a credit of one magnitude come to nothing, and a sum of two
    /// of one direction keeps it. This is the whole of the arithmetic the
    /// directed amount exists for.
    #[test]
    fn opposite_amounts_net_to_nothing(a in 1i64..1_000_000, b in 1i64..1_000_000) {
        let credit = money(a);
        prop_assert!(credit.checked_net(&credit.clone().reversed()).unwrap().is_zero());

        let sum = credit.checked_add(&money(b)).unwrap();
        prop_assert_eq!(sum.direction(), Direction::Credit);
        prop_assert_eq!(sum.minor_units(), i128::from(a) + i128::from(b));

        let netted = money(a).into_debit().checked_net(&money(b)).unwrap();
        prop_assert_eq!(netted.minor_units(), (i128::from(a) - i128::from(b)).abs());
        // The larger operand keeps its own side, so the magnitude above is not
        // the whole of the result.
        let expected = if a > b {
            Direction::Debit
        } else {
            Direction::Credit
        };
        prop_assert_eq!(netted.direction(), expected);

        // A debit and a credit refuse to add, whichever way round they come.
        prop_assert!(money(a).into_debit().checked_add(&money(b)).is_err());
        prop_assert!(money(a).checked_add(&money(b).into_debit()).is_err());
    }
}

/// `MovementDraft` is consumed by `resolve_envelope`, so the helper above
/// rebuilds it per call. This asserts the shape the helper relies on.
#[test]
fn a_draft_names_one_net_per_movement_on_each_side() {
    let MovementDraft {
        creates,
        debits,
        credits,
    } = draft_movements(&payment(10)).expect("a drafted movement converts");
    assert_eq!(creates.len(), 1);
    assert_eq!(debits.len(), 1);
    assert_eq!(credits.len(), 1);
}

proptest! {
    /// The whole point of a split: the parts sum to the total, for any weights
    /// and any amount. A rule that loses a minor unit destroys value, and a rule
    /// that gains one creates it.
    #[test]
    fn a_split_always_sums_to_its_total(
        total in 0i64..1_000_000_000,
        weights in prop::collection::vec(0u64..1000, 1..32),
    ) {
        prop_assume!(weights.iter().any(|w| *w > 0));
        let parts = allocate(&money(total), &weights).expect("a valid split succeeds");
        prop_assert_eq!(parts.len(), weights.len());
        let summed: i128 = parts.iter().map(|p| p.minor_units()).sum();
        prop_assert_eq!(summed, total as i128);
    }

    /// No party ever receives a negative share. A split distributes value, so a
    /// part below zero would be a claim against a party and not a payment.
    #[test]
    fn no_part_of_a_split_is_negative(
        total in 0i64..1_000_000_000,
        weights in prop::collection::vec(0u64..1000, 1..32),
    ) {
        prop_assume!(weights.iter().any(|w| *w > 0));
        for part in allocate(&money(total), &weights).expect("a valid split succeeds") {
            prop_assert!(part.minor_units() >= 0);
        }
    }

    /// A party with no weight receives nothing, whatever the others hold.
    #[test]
    fn a_zero_weight_never_receives(
        total in 0i64..1_000_000_000,
        before in prop::collection::vec(1u64..1000, 1..8),
        after in prop::collection::vec(1u64..1000, 1..8),
    ) {
        let at = before.len();
        let mut weights = before;
        weights.push(0);
        weights.extend(after);
        let parts = allocate(&money(total), &weights).expect("a valid split succeeds");
        prop_assert_eq!(parts[at].minor_units(), 0);
    }

    /// Each part is within one minor unit of its exact share. That is what
    /// makes largest remainder the fairest rule and not merely a total one.
    #[test]
    fn every_part_is_within_one_unit_of_its_exact_share(
        total in 0i64..1_000_000,
        weights in prop::collection::vec(1u64..100, 1..16),
    ) {
        let sum: i128 = weights.iter().map(|w| *w as i128).sum();
        let parts = allocate(&money(total), &weights).expect("a valid split succeeds");
        for (part, weight) in parts.iter().zip(&weights) {
            let exact = total as i128 * *weight as i128;
            let got = part.minor_units() * sum;
            prop_assert!(
                (got - exact).abs() < sum,
                "a part is more than one unit from its share"
            );
        }
    }

    /// The same input always gives the same split, which is what lets two nodes
    /// compute one allocation and agree.
    #[test]
    fn a_split_is_deterministic(
        total in 0i64..1_000_000_000,
        weights in prop::collection::vec(0u64..1000, 1..32),
    ) {
        prop_assume!(weights.iter().any(|w| *w > 0));
        let left = allocate(&money(total), &weights).expect("a valid split succeeds");
        let right = allocate(&money(total), &weights).expect("a valid split succeeds");
        prop_assert_eq!(
            left.iter().map(|p| p.minor_units()).collect::<Vec<_>>(),
            right.iter().map(|p| p.minor_units()).collect::<Vec<_>>()
        );
    }
}
