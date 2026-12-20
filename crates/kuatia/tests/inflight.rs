//! Integration tests for inflight holds (authorize / confirm / void).
//!
//! The example here is the confirmed trade of the record, between A and B with
//! a fee account, over two assets:
//!
//! ```text
//! A -> B   -> 100 EUR
//! B -> A   ->  10 BTC
//! A -> fee ->   1 BTC
//! B -> fee ->   1 EUR
//! ```
//!
//! Once authorized, the funds park in per-destination holding accounts. The
//! hold of `fee` collects EUR from B and BTC from A.

use std::collections::BTreeMap;
use std::sync::Arc;

use kuatia::ledger::MAX_BATCH_TRANSFERS;
use kuatia::prelude::*;

/// An amount of `asset` in minor units. An amount compares by asset id, and the
/// tests register these same ids. So a row built here is equivalent to one read
/// back from the registry.
fn money<V>(asset: AssetId, value: V) -> Amount
where
    Amount: TryFrom<(V, Arc<Asset>)>,
    <Amount as TryFrom<(V, Arc<Asset>)>>::Error: std::fmt::Debug,
{
    Amount::try_from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
        .expect("a non-negative test amount")
}

fn eur() -> AssetId {
    AssetId::new(1)
}
fn btc() -> AssetId {
    AssetId::new(2)
}
fn make_account(id: i64, flags: AccountFlags) -> Account {
    Account {
        id: AccountId::new(id),
        version: 1,
        flags,
        book: BookId(0),
        metadata: BTreeMap::new(),
    }
}

async fn deposit(ledger: &Arc<Ledger>, to: impl Into<AccountId>, asset: AssetId, amount: i64) {
    let t = TransferBuilder::new()
        .transfer(99, to, money(asset, amount))
        .build()
        .unwrap();
    ledger.commit(t).await.unwrap();
}

/// A ledger with accounts A, B, fee and external. A holds 100 EUR plus 1 BTC,
/// and B holds 10 BTC plus 1 EUR.
async fn setup() -> Arc<Ledger> {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    for id in [1, 2, 3] {
        ledger
            .store()
            .create_account(make_account(id, AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT))
            .await
            .unwrap();
    }
    ledger
        .store()
        .create_account(make_account(99, AccountFlags::empty()))
        .await
        .unwrap();
    for asset in [
        Asset::new(eur(), "EUR", "\u{20ac}", 2),
        Asset::new(btc(), "BTC", "\u{20bf}", 8),
    ] {
        ledger.create_asset(asset).await.unwrap();
    }
    deposit(&ledger, 1, eur(), 100).await;
    deposit(&ledger, 1, btc(), 1).await;
    deposit(&ledger, 2, btc(), 10).await;
    deposit(&ledger, 2, eur(), 1).await;
    ledger
}

fn trade() -> Transfer {
    TransferBuilder::new()
        .transfer(1, 2, money(eur(), 100))
        .transfer(2, 1, money(btc(), 10))
        .transfer(1, 3, money(btc(), 1))
        .transfer(2, 3, money(eur(), 1))
        .build()
        .unwrap()
}

async fn bal(ledger: &Arc<Ledger>, account: impl Into<AccountId>, asset: AssetId) -> i128 {
    ledger.balance(account, &asset).await.unwrap().minor_units()
}

/// A one-movement confirm set, built with the same `.transfer()` interface as a
/// transfer. `from` is the funder of the leg, and `to` is its destination.
fn confirm_one(
    from: impl Into<AccountId>,
    to: impl Into<AccountId>,
    asset: AssetId,
    amount: i64,
) -> Transfer {
    TransferBuilder::new()
        .transfer(from, to, money(asset, amount))
        .build()
        .unwrap()
}

/// After an authorize, funds leave the payers and sit in the holds. The
/// balances of the payers drop to zero, and the destinations have nothing yet.
#[tokio::test]
async fn authorize_parks_funds_in_holds() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    // Payers emptied.
    assert_eq!(bal(&ledger, 1, eur()).await, 0);
    assert_eq!(bal(&ledger, 1, btc()).await, 0);
    assert_eq!(bal(&ledger, 2, eur()).await, 0);
    assert_eq!(bal(&ledger, 2, btc()).await, 0);

    // Destinations untouched.
    assert_eq!(bal(&ledger, 2, eur()).await, 0);
    assert_eq!(bal(&ledger, 3, eur()).await, 0);

    // Three holds are open, and status reports everything Held.
    assert_eq!(ledger.list_open_inflights().await.unwrap().len(), 3);
    let status = ledger.inflight_status(&auth.inflight).await.unwrap();
    assert_eq!(status.state, InflightState::Held);
    let total_held = status
        .legs
        .iter()
        .map(|l| l.held.minor_units())
        .sum::<i128>();
    let total_auth = status
        .legs
        .iter()
        .map(|l| l.authorized.minor_units())
        .sum::<i128>();
    assert_eq!(total_held, total_auth);
}

/// A confirm of the whole transaction settles every leg to its destination and
/// closes the holds. The net result equals the original trade.
#[tokio::test]
async fn confirm_all_settles_to_destinations() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    ledger.confirm_all(&auth.inflight).await.unwrap();

    assert_eq!(bal(&ledger, 2, eur()).await, 100);
    assert_eq!(bal(&ledger, 1, btc()).await, 10);
    assert_eq!(bal(&ledger, 3, eur()).await, 1);
    assert_eq!(bal(&ledger, 3, btc()).await, 1);

    // Holds drained and closed.
    assert!(ledger.list_open_inflights().await.unwrap().is_empty());
    let status = ledger.inflight_status(&auth.inflight).await.unwrap();
    assert_eq!(status.state, InflightState::Confirmed);
}

/// A void returns every held posting to the funder the leg table records. That
/// covers the multi-asset fee hold, which two different accounts funded.
#[tokio::test]
async fn void_returns_funds_to_funders() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    ledger.void(&auth.inflight).await.unwrap();

    // Everyone is back where they started.
    assert_eq!(bal(&ledger, 1, eur()).await, 100);
    assert_eq!(bal(&ledger, 1, btc()).await, 1);
    assert_eq!(bal(&ledger, 2, btc()).await, 10);
    assert_eq!(bal(&ledger, 2, eur()).await, 1);
    assert_eq!(bal(&ledger, 3, eur()).await, 0);
    assert_eq!(bal(&ledger, 3, btc()).await, 0);

    assert!(ledger.list_open_inflights().await.unwrap().is_empty());
    let status = ledger.inflight_status(&auth.inflight).await.unwrap();
    assert_eq!(status.state, InflightState::Voided);
}

/// A partial confirm delivers a slice and leaves the rest held. A confirm of
/// the rest drains and closes the hold.
#[tokio::test]
async fn partial_confirm_then_confirm_remainder() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    ledger
        .confirm(&auth.inflight, confirm_one(1, 2, eur(), 40))
        .await
        .unwrap();
    assert_eq!(bal(&ledger, 2, eur()).await, 40);

    // The B/EUR leg is partially confirmed.
    let status = ledger.inflight_status(&auth.inflight).await.unwrap();
    let leg = status
        .legs
        .iter()
        .find(|l| l.destination.id == 2 && l.held.asset_id() == eur())
        .unwrap();
    assert_eq!(leg.authorized.minor_units(), 100);
    assert_eq!(leg.confirmed.minor_units(), 40);
    assert_eq!(leg.held.minor_units(), 60);
    assert_eq!(status.state, InflightState::PartiallyConfirmed);

    // Confirm the rest.
    ledger
        .confirm(&auth.inflight, confirm_one(1, 2, eur(), 60))
        .await
        .unwrap();
    assert_eq!(bal(&ledger, 2, eur()).await, 100);
    // The B hold is now closed (its only asset drained).
    assert!(
        !ledger
            .list_open_inflights()
            .await
            .unwrap()
            .contains(&leg.hold)
    );
}

/// A partial confirm and then a void. The slice reaches the destination, and
/// the rest returns to the funder.
#[tokio::test]
async fn partial_confirm_then_void_remainder() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    ledger
        .confirm(&auth.inflight, confirm_one(1, 2, eur(), 40))
        .await
        .unwrap();
    ledger.void(&auth.inflight).await.unwrap();

    // B kept the confirmed 40 EUR from its own hold, and got its 1 EUR fee
    // contribution back from the (now voided) fee hold: 41 total. A got the
    // remaining 60 EUR of B's hold back.
    assert_eq!(bal(&ledger, 2, eur()).await, 41);
    assert_eq!(bal(&ledger, 1, eur()).await, 60);

    let status = ledger.inflight_status(&auth.inflight).await.unwrap();
    let leg = status
        .legs
        .iter()
        .find(|l| l.destination.id == 2 && l.held.asset_id() == eur())
        .unwrap();
    assert_eq!(leg.confirmed.minor_units(), 40);
    assert_eq!(leg.voided.minor_units(), 60);
    assert_eq!(leg.held.minor_units(), 0);
    assert_eq!(status.state, InflightState::Mixed);
}

/// A confirm of more than is held is rejected. The `NoOverdraft` hold makes
/// over-confirmation impossible.
#[tokio::test]
async fn over_confirm_is_rejected() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    let err = ledger
        .confirm(&auth.inflight, confirm_one(1, 2, eur(), 101))
        .await
        .unwrap_err();
    assert!(matches!(err, LedgerError::Selection(_)));
    // Nothing moved.
    assert_eq!(bal(&ledger, 2, eur()).await, 0);
}

/// A single confirm call settles several legs at once, built with the same
/// `.transfer()` interface as a transfer.
#[tokio::test]
async fn batch_confirm_multiple_legs() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    // Confirm B's EUR leg and A's BTC leg in one call.
    let confirms = TransferBuilder::new()
        .transfer(1, 2, money(eur(), 100))
        .transfer(2, 1, money(btc(), 10))
        .build()
        .unwrap();
    let receipts = ledger.confirm(&auth.inflight, confirms).await.unwrap();
    assert_eq!(receipts.len(), 2);

    assert_eq!(bal(&ledger, 2, eur()).await, 100);
    assert_eq!(bal(&ledger, 1, btc()).await, 10);
    // The fee hold is untouched, so it is still open.
    assert_eq!(bal(&ledger, 3, eur()).await, 0);
    assert_eq!(bal(&ledger, 3, btc()).await, 0);
    assert_eq!(ledger.list_open_inflights().await.unwrap().len(), 1);

    let status = ledger.inflight_status(&auth.inflight).await.unwrap();
    assert_eq!(status.state, InflightState::PartiallyConfirmed);
}

/// A confirm of a movement whose `(from, to, asset)` has no leg is rejected.
#[tokio::test]
async fn confirm_unknown_leg_is_rejected() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    // fee never funded a BTC leg to B.
    let err = ledger
        .confirm(&auth.inflight, confirm_one(3, 2, btc(), 1))
        .await
        .unwrap_err();
    assert!(matches!(err, LedgerError::InflightLegNotFound { .. }));
}

/// A destination can hold several inflights at once, one per distinct trade,
/// each under its own subaccount. The *same* trade cannot be authorized twice
/// while it is open, because its holds are already there.
#[tokio::test]
async fn concurrent_inflights_per_account() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    // Re-authorizing the identical trade collides on the derived hold subaccount.
    let err = ledger.authorize(trade()).await.unwrap_err();
    assert!(matches!(err, LedgerError::InflightAlreadyOpen(_)));

    // A different trade to the same destination B opens a second, independent
    // inflight under a different subaccount.
    deposit(&ledger, 1, eur(), 10).await;
    let other = TransferBuilder::new()
        .transfer(1, 2, money(eur(), 10))
        .build()
        .unwrap();
    let auth2 = ledger.authorize(other).await.unwrap();
    assert_ne!(auth.inflight, auth2.inflight);

    // Both are open at once: B has two inflight holds under distinct subaccounts.
    let b_holds = ledger
        .list_subaccounts(2)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.sub != 0)
        .count();
    assert_eq!(b_holds, 2);
}

/// After a full confirm closes the holds, a fresh inflight to the same
/// destinations is allowed again.
#[tokio::test]
async fn reauthorize_after_settlement() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();
    ledger.confirm_all(&auth.inflight).await.unwrap();

    // B now holds 100 EUR; authorize a new hold of 30 of it to fee.
    let again = TransferBuilder::new()
        .transfer(2, 3, money(eur(), 30))
        .build()
        .unwrap();
    let auth2 = ledger.authorize(again).await.unwrap();
    assert_eq!(bal(&ledger, 2, eur()).await, 70);
    ledger.confirm_all(&auth2.inflight).await.unwrap();
    assert_eq!(bal(&ledger, 3, eur()).await, 31);
}

/// A call against a transfer id that is unknown, or not an inflight, is a clean
/// error.
#[tokio::test]
async fn unknown_inflight_is_an_error() {
    let ledger = setup().await;
    let bogus = TransferId([7u8; 32]);
    assert!(matches!(
        ledger.confirm_all(&bogus).await.unwrap_err(),
        LedgerError::InflightNotFound(_)
    ));
}

/// Balances are always segregated by subaccount. The account query lists the
/// main subaccount and each open hold separately, and never sums them.
#[tokio::test]
async fn balances_are_segregated_by_subaccount() {
    let ledger = setup().await;
    let _auth = ledger.authorize(trade()).await.unwrap();

    // B's EUR across subaccounts: the main (0, now empty) and its inflight hold.
    let all = ledger.balances(2, &eur(), None).await.unwrap();
    let main = all.iter().find(|e| e.account.sub == 0).unwrap();
    assert_eq!(main.amount.minor_units(), 0); // B's own 1 EUR went into the fee hold
    let hold = all.iter().find(|e| e.account.sub != 0).unwrap();
    assert_eq!(hold.amount.minor_units(), 100); // A's 100 EUR parked for B
    assert_eq!(all.len(), 2);

    // Filtering to the main subaccount returns only it (still segregated form).
    let only_main = ledger.balances(2, &eur(), Some(0)).await.unwrap();
    assert_eq!(only_main.len(), 1);
    assert_eq!(only_main[0].account.sub, 0);
}

// ---------------------------------------------------------------------------
// Expiry
// ---------------------------------------------------------------------------

/// An authorization with no expiry is never swept, however late the sweep runs.
#[tokio::test]
async fn a_hold_without_an_expiry_is_never_swept() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    assert!(ledger.expire_due(i64::MAX).await.unwrap().is_empty());
    assert!(
        ledger
            .expire(&auth.inflight, i64::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(bal(&ledger, 1, eur()).await, 0, "funds are still held");
}

/// An expiry in the future is a permission and not a schedule. Nothing moves
/// until the sweep runs with a clock past it.
#[tokio::test]
async fn a_hold_is_swept_only_once_its_expiry_has_passed() {
    let ledger = setup().await;
    let auth = ledger.authorize_until(trade(), 5_000).await.unwrap();

    assert!(ledger.expire_due(4_999).await.unwrap().is_empty());
    assert_eq!(bal(&ledger, 1, eur()).await, 0);

    let swept = ledger.expire_due(5_000).await.unwrap();
    assert_eq!(swept, vec![auth.inflight], "the inflight is reported once");

    // The funders have their money back, exactly as a void returns it.
    assert_eq!(bal(&ledger, 1, eur()).await, 100);
    assert_eq!(bal(&ledger, 2, btc()).await, 10);
    assert_eq!(bal(&ledger, 1, btc()).await, 1);
    assert_eq!(bal(&ledger, 2, eur()).await, 1);
}

/// A partially confirmed authorization expires only what is still held. What
/// was delivered stays delivered.
#[tokio::test]
async fn expiry_returns_the_remainder_and_leaves_confirmations() {
    let ledger = setup().await;
    let auth = ledger.authorize_until(trade(), 1_000).await.unwrap();

    let part = TransferBuilder::new()
        .transfer(1, 2, money(eur(), 40))
        .build()
        .unwrap();
    ledger.confirm(&auth.inflight, part).await.unwrap();

    assert_eq!(ledger.expire_due(1_000).await.unwrap(), vec![auth.inflight]);

    // B put its own 1 EUR into the fee hold at authorize and that leg was never
    // confirmed, so the sweep returns it: 40 delivered plus the 1 back.
    assert_eq!(bal(&ledger, 2, eur()).await, 41);
    assert_eq!(bal(&ledger, 1, eur()).await, 60, "the remainder came back");
    assert_eq!(
        bal(&ledger, 3, eur()).await,
        0,
        "nothing settled to the fee"
    );
}

/// A second sweep is not an error, and it moves nothing. The holds are drained
/// and closed, so no inflight is left to find.
#[tokio::test]
async fn sweeping_twice_moves_nothing_the_second_time() {
    let ledger = setup().await;
    ledger.authorize_until(trade(), 1).await.unwrap();

    assert_eq!(ledger.expire_due(10).await.unwrap().len(), 1);
    let before = bal(&ledger, 1, eur()).await;
    assert!(ledger.expire_due(10).await.unwrap().is_empty());
    assert_eq!(bal(&ledger, 1, eur()).await, before);
}

/// A confirmation of several legs settles in one transaction. A leg that the
/// store refuses leaves none of the earlier legs applied (ADR-0032).
#[tokio::test]
async fn a_refused_leg_leaves_the_whole_confirmation_unapplied() {
    let ledger = setup().await;
    let auth = ledger.authorize(trade()).await.unwrap();

    // A is the destination of the BTC leg, so the freeze guard refuses that
    // leg inside the commit transaction and not before it.
    ledger.freeze(1i64).await.unwrap();

    let confirms = TransferBuilder::new()
        .transfer(1, 2, money(eur(), 100))
        .transfer(2, 1, money(btc(), 10))
        .build()
        .unwrap();
    let err = ledger.confirm(&auth.inflight, confirms).await.unwrap_err();
    assert!(
        matches!(err, LedgerError::BatchRejected { index: 1, .. }),
        "got {err:?}"
    );
    assert_eq!(
        bal(&ledger, 2, eur()).await,
        0,
        "the EUR leg before the refused one did not apply"
    );
}

/// Two movements that draw the same hold are checked against what that hold
/// holds once. Before the settlement became one transaction each was checked
/// against the same figure, so the pair could over-confirm.
#[tokio::test]
async fn two_movements_on_one_hold_cannot_over_confirm() {
    let ledger = setup().await;
    // Both funders deliver EUR to the fee account, so one hold collects both.
    let shared = TransferBuilder::new()
        .transfer(1, 3, money(eur(), 1))
        .transfer(2, 3, money(eur(), 1))
        .build()
        .unwrap();
    let auth = ledger.authorize(shared).await.unwrap();

    let confirms = TransferBuilder::new()
        .transfer(1, 3, money(eur(), 2))
        .transfer(2, 3, money(eur(), 1))
        .build()
        .unwrap();
    let err = ledger.confirm(&auth.inflight, confirms).await.unwrap_err();
    assert!(matches!(err, LedgerError::Selection(_)), "got {err:?}");
    assert_eq!(bal(&ledger, 3, eur()).await, 0, "nothing settled");
}

/// One transaction bounds how many legs a confirmation takes, which is the cost
/// of the atomic settlement (ADR-0032).
#[tokio::test]
async fn a_confirmation_over_the_batch_cap_is_refused() {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    ledger
        .store()
        .create_account(make_account(99, AccountFlags::empty()))
        .await
        .unwrap();
    ledger
        .create_asset(Asset::new(eur(), "EUR", "\u{20ac}", 2))
        .await
        .unwrap();
    let count = i64::try_from(MAX_BATCH_TRANSFERS).unwrap() + 1;
    let mut builder = TransferBuilder::new();
    for id in 0..count {
        let dest = 1000 + id;
        ledger
            .store()
            .create_account(make_account(
                dest,
                AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT,
            ))
            .await
            .unwrap();
        builder = builder.transfer(99, dest, money(eur(), 1));
    }
    let auth = ledger.authorize(builder.build().unwrap()).await.unwrap();

    let mut confirms = TransferBuilder::new();
    for id in 0..count {
        confirms = confirms.transfer(99, 1000 + id, money(eur(), 1));
    }
    let err = ledger
        .confirm(&auth.inflight, confirms.build().unwrap())
        .await
        .unwrap_err();
    assert!(
        matches!(err, LedgerError::BatchTooLarge { .. }),
        "got {err:?}"
    );
}
