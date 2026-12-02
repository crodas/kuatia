//! Concurrency tests for the atomic commit path over `InMemoryStore`.
//!
//! A commit resolves and validates read-only, then hands the effects to the
//! store's atomic `commit_envelope`, which applies them (and re-checks
//! double-spend, freeze/close, and the floor) under one set of locks. The races
//! worth testing are therefore between concurrent commits that share one
//! `Arc<Ledger>` and contend on the same postings or account. The generated
//! conformance suite only drives the store sequentially, so none of this is
//! covered there.
//!
//! These tests run on a multi-thread runtime and use `tokio::spawn` so the
//! commits genuinely interleave rather than run to completion one at a time.

#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::sync::Arc;

use kuatia::ledger::Ledger;
use kuatia::mem_store::InMemoryStore;
use kuatia_core::*;

/// An amount of `asset` in minor units. An amount compares by asset id, and the
/// tests register these same ids, so building the row here is equivalent to
/// reading it back from the registry.
fn money<V>(asset: AssetId, value: V) -> Amount
where
    Amount: From<(V, Arc<Asset>)>,
{
    Amount::from((value, Arc::new(Asset::new(asset, "TEST", "$", 2))))
}

fn usd() -> AssetId {
    AssetId::new(1)
}

fn account(id: i64) -> AccountId {
    AccountId::new(id)
}

fn external() -> AccountId {
    AccountId::new(99)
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

/// Register the assets these tests read. A balance read hydrates its asset from
/// the registry, so an unregistered one has no amount to report.
async fn register_assets(ledger: &Arc<Ledger>) {
    ledger
        .create_asset(Asset::new(usd(), "USD", "$", 2))
        .await
        .unwrap();
}

/// A ledger with overdraft-forbidding accounts `1..=n` plus an external account.
async fn ledger_with_accounts(n: i64) -> Arc<Ledger> {
    let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
    for id in 1..=n {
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
    register_assets(&ledger).await;
    ledger
}

async fn deposit(ledger: &Arc<Ledger>, to: AccountId, amount: i64) {
    let transfer = TransferBuilder::new()
        .deposit(to, money(usd(), amount), external())
        .build()
        .unwrap();
    ledger.commit(transfer).await.unwrap();
}

// ---------------------------------------------------------------------------
// 1. Double-spend prevention (the headline invariant)
// ---------------------------------------------------------------------------

/// Many transfers concurrently try to spend the *same* funded posting to
/// different recipients. Exactly one may win: inside the atomic commit the
/// winner deletes the single live posting, and every other commit finds it gone
/// and is rejected with `DoubleSpend`.
/// The ledger stays conserved: the payer ends at zero and exactly one recipient
/// receives the full amount.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_double_spend_has_one_winner() {
    const RECIPIENTS: i64 = 8;
    let ledger = ledger_with_accounts(1 + RECIPIENTS).await;

    // Account 1 holds a single Active posting of 100.
    deposit(&ledger, account(1), 100).await;

    // Fire one full-balance payment per recipient, all at once.
    let mut handles = Vec::new();
    for recipient in 2..=(1 + RECIPIENTS) {
        let ledger = Arc::clone(&ledger);
        handles.push(tokio::spawn(async move {
            let transfer = TransferBuilder::new()
                .pay(account(1), account(recipient), money(usd(), 100))
                .build()
                .unwrap();
            ledger.commit(transfer).await
        }));
    }

    let mut winners = 0;
    for h in handles {
        if h.await.unwrap().is_ok() {
            winners += 1;
        }
    }
    assert_eq!(winners, 1, "exactly one concurrent spend may succeed");

    // Conservation: payer drained, exactly one recipient credited, total = 100.
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        0
    );
    let mut credited = 0;
    let mut total: i128 = 0;
    for recipient in 2..=(1 + RECIPIENTS) {
        let bal = ledger
            .balance(&account(recipient), &usd())
            .await
            .unwrap()
            .minor_units();
        if bal != 0 {
            credited += 1;
            assert_eq!(bal, 100);
        }
        total = total.checked_add(bal).unwrap();
    }
    assert_eq!(credited, 1, "exactly one recipient is credited");
    assert_eq!(total, 100, "value is conserved");
}

// ---------------------------------------------------------------------------
// 2. Idempotency
// ---------------------------------------------------------------------------

/// Re-committing an already-committed envelope returns the same receipt and does
/// not move value a second time. This is the sequential idempotency contract
/// that `commit_envelope` guarantees via its content-addressed short-circuit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recommit_same_envelope_is_idempotent() {
    let ledger = ledger_with_accounts(2).await;
    deposit(&ledger, account(1), 100).await;

    let transfer = TransferBuilder::new()
        .pay(account(1), account(2), money(usd(), 50))
        .build()
        .unwrap();
    let envelope = ledger.resolve(&transfer).await.unwrap();

    let first = ledger.commit_envelope(envelope.clone()).await.unwrap();
    let second = ledger.commit_envelope(envelope).await.unwrap();

    assert_eq!(first, second, "replay returns the original receipt");
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
}

/// The same envelope committed concurrently from many tasks. Because the
/// content-addressed id is the idempotency key, value moves exactly once no
/// matter how the commits interleave: one task applies the transfer and the rest
/// observe the stored record and return its receipt. Every successful receipt is
/// identical, and the balances move once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_identical_commits_move_value_once() {
    const TASKS: usize = 8;
    let ledger = ledger_with_accounts(2).await;
    deposit(&ledger, account(1), 100).await;

    let transfer = TransferBuilder::new()
        .pay(account(1), account(2), money(usd(), 50))
        .build()
        .unwrap();
    let envelope = ledger.resolve(&transfer).await.unwrap();

    let mut handles = Vec::new();
    for _ in 0..TASKS {
        let ledger = Arc::clone(&ledger);
        let envelope = envelope.clone();
        handles.push(tokio::spawn(async move {
            ledger.commit_envelope(envelope).await
        }));
    }

    let mut receipts = Vec::new();
    for h in handles {
        if let Ok(receipt) = h.await.unwrap() {
            receipts.push(receipt);
        }
    }

    assert!(!receipts.is_empty(), "at least one commit succeeds");
    let first = &receipts[0];
    assert!(
        receipts.iter().all(|r| r == first),
        "every successful commit returns the same receipt"
    );

    // Value moved exactly once, and exactly one transfer is stored.
    assert_eq!(
        ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
    assert_eq!(
        ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units(),
        50
    );
    assert!(
        ledger
            .store()
            .get_transfer(&first.transfer_id)
            .await
            .unwrap()
            .is_some(),
        "the committed transfer is persisted"
    );
}

// ---------------------------------------------------------------------------
// 3. Freeze vs. commit race
// ---------------------------------------------------------------------------

/// Freezing an account concurrently with a payment out of it must leave a
/// consistent state. The freeze is an atomic transition and the payment is an
/// atomic commit that re-checks the account's frozen flag inside its
/// transaction, so the two serialize one way or the other: either the payment
/// commits first and the freeze lands on top, or the freeze commits first and
/// the payment's in-transaction freeze check rejects the now-frozen account.
/// There is no middle ground where value moves out of a frozen account. Value is
/// always conserved and the payment is all-or-nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn freeze_during_commit_stays_consistent() {
    // Race is timing-dependent; run several fresh rounds to sample interleavings.
    for _ in 0..24 {
        let ledger = ledger_with_accounts(2).await;
        deposit(&ledger, account(1), 100).await;

        let freezer = {
            let ledger = Arc::clone(&ledger);
            tokio::spawn(async move { ledger.freeze(&account(1)).await })
        };
        let payer = {
            let ledger = Arc::clone(&ledger);
            tokio::spawn(async move {
                let transfer = TransferBuilder::new()
                    .pay(account(1), account(2), money(usd(), 50))
                    .build()
                    .unwrap();
                ledger.commit(transfer).await
            })
        };
        freezer.await.unwrap().expect("freeze always succeeds");
        let paid = payer.await.unwrap().is_ok();

        let b1 = ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units();
        let b2 = ledger
            .balance(&account(2), &usd())
            .await
            .unwrap()
            .minor_units();

        // Conservation and all-or-nothing, keyed on whether the pay committed.
        assert_eq!(
            b1.checked_add(b2).unwrap(),
            100,
            "value is conserved regardless of who won"
        );
        if paid {
            assert_eq!(b1, 50);
            assert_eq!(b2, 50);
        } else {
            assert_eq!(b1, 100);
            assert_eq!(b2, 0);
        }

        // The account is frozen either way; no further payment may leave it.
        assert!(ledger.get_account(&account(1)).await.unwrap().is_frozen());
        let after = TransferBuilder::new()
            .pay(account(1), account(2), money(usd(), 10))
            .build()
            .unwrap();
        assert!(
            ledger.commit(after).await.is_err(),
            "a frozen account cannot pay"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. Disjoint transfers all commit and conserve
// ---------------------------------------------------------------------------

/// Concurrent transfers over non-overlapping accounts never contend, so all of
/// them commit and total value is conserved. This is the throughput counterpart
/// to the double-spend test: parallelism is only constrained where postings are
/// actually shared.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disjoint_transfers_all_commit_and_conserve() {
    const PAIRS: i64 = 8;
    // Accounts 1..=2*PAIRS: odd = payer (funded), even = payee.
    let ledger = ledger_with_accounts(2 * PAIRS).await;
    for k in 0..PAIRS {
        deposit(&ledger, account(2 * k + 1), 100).await;
    }

    let mut handles = Vec::new();
    for k in 0..PAIRS {
        let ledger = Arc::clone(&ledger);
        handles.push(tokio::spawn(async move {
            let transfer = TransferBuilder::new()
                .pay(account(2 * k + 1), account(2 * k + 2), money(usd(), 100))
                .build()
                .unwrap();
            ledger.commit(transfer).await
        }));
    }
    for h in handles {
        h.await.unwrap().expect("disjoint transfers never contend");
    }

    let mut total: i128 = 0;
    for id in 1..=(2 * PAIRS) {
        let bal = ledger
            .balance(&account(id), &usd())
            .await
            .unwrap()
            .minor_units();
        let expected = if id % 2 == 0 { 100 } else { 0 };
        assert_eq!(bal, expected, "account {id} settled");
        total = total.checked_add(bal).unwrap();
    }
    assert_eq!(total, i128::from(100 * PAIRS), "value is conserved");
}

// ---------------------------------------------------------------------------
// 5. Concurrent overdraft conserves value
// ---------------------------------------------------------------------------

/// An overdraft account (no `DEBIT_MUST_NOT_EXCEED_CREDIT` flag) can be spent
/// past its balance concurrently; every shortfall becomes a real negative
/// posting, never minted value. This asserts the invariant that always holds:
/// per-asset conservation, even under concurrent overdraft.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_overdraft_conserves_value() {
    const PAYEES: i64 = 8;
    for _ in 0..64 {
        let ledger = Arc::new(Ledger::new(InMemoryStore::new()));
        register_assets(&ledger).await;
        // Account 1 permits overdraft (the default); payees forbid it.
        ledger
            .store()
            .create_account(make_account(1, AccountFlags::empty()))
            .await
            .unwrap();
        for payee in 2..=(1 + PAYEES) {
            ledger
                .store()
                .create_account(make_account(
                    payee,
                    AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT,
                ))
                .await
                .unwrap();
        }

        // One payment of 60 to each distinct payee from an empty overdraft
        // account (distinct payees keep the envelopes distinct, so they are not
        // collapsed by content-addressed idempotency). Each shortfall is covered
        // by a negative offset posting.
        let mut handles = Vec::new();
        for payee in 2..=(1 + PAYEES) {
            let ledger = Arc::clone(&ledger);
            handles.push(tokio::spawn(async move {
                let transfer = TransferBuilder::new()
                    .pay(account(1), account(payee), money(usd(), 60))
                    .build()
                    .unwrap();
                ledger.commit(transfer).await
            }));
        }
        for h in handles {
            let _ = h.await.unwrap();
        }

        let mut total = ledger
            .balance(&account(1), &usd())
            .await
            .unwrap()
            .minor_units();
        for payee in 2..=(1 + PAYEES) {
            total = total
                .checked_add(
                    ledger
                        .balance(&account(payee), &usd())
                        .await
                        .unwrap()
                        .minor_units(),
                )
                .unwrap();
        }
        assert_eq!(total, 0, "value is conserved under concurrent overdraft");
    }
}
