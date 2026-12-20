#![allow(missing_docs)]
#![cfg(feature = "sqlite")]

use std::sync::Arc;

use kuatia_storage::events::{LedgerEvent, LedgerEventKind};
use kuatia_storage::store::{
    AccountStore, AssetStore, BalanceCachePoint, BalanceProjectionStore, CommitOutcome,
    CommitRequest, CommitStore, PostingScope, PostingStore, TransferQuery, TransferRecord,
    TransferStore,
};
use kuatia_storage::store_tests::{seed_live, spend_live};
use kuatia_storage_sql::SqlStore;
use kuatia_types::internals;
use kuatia_types::internals::{Cent, decode_storage_i128, encode_storage_i128};
use kuatia_types::*;
use sqlx::{Any, Pool, Row};

/// An amount of `asset` in minor units. These tests assert on ids and values,
/// and an amount compares by asset id, so the metadata here is filler.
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

async fn new_pool() -> Pool<Any> {
    kuatia_storage_sql::install_drivers().expect("install sqlite money functions");
    sqlx::any::AnyPoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap()
}

async fn new_store() -> SqlStore {
    let store = SqlStore::new(new_pool().await);
    store.migrate().await.unwrap();
    store
}

/// A database written before the side tag upgrades and reads back correctly.
///
/// Migration 020 splits one signed amount column into a magnitude and a
/// direction, and converts every row it finds.
///
/// A ledger written before it stored a leg as one signed value, so -250 was a
/// debit of 250. The split has to keep that reading, and it has to keep the
/// balance over the rows. On SQLite the column is the order-preserving BLOB, so
/// the negative row is found by a byte comparison against the encoding of zero,
/// and nothing decodes a value to classify it.
#[tokio::test]
async fn migration_020_splits_the_signed_value() {
    let pool = new_pool().await;

    // The schema as it stood at 019, with the one signed amount column.
    for sql in [
        "CREATE TABLE postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value BLOB NOT NULL, PRIMARY KEY (transfer_id, idx))",
        "CREATE TABLE live_postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value BLOB NOT NULL, PRIMARY KEY (transfer_id, idx))",
        "CREATE TABLE balance_projection (id BIGINT NOT NULL, account BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, balance BLOB NOT NULL, debit_total BLOB NOT NULL, credit_total BLOB NOT NULL, watermark BIGINT NOT NULL, PRIMARY KEY (id))",
        "CREATE TABLE assets (id INTEGER PRIMARY KEY, code TEXT NOT NULL, data TEXT NOT NULL)",
        "CREATE TABLE _migrations (name TEXT PRIMARY KEY)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "013_value_date",
        "014_assets",
        "015_asset_code_unique",
        "016_transfer_accounts_time",
        "017_turnover",
        "018_canonical_version",
        "019_live_cover_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (idx, value) in [(0i16, 400i128), (1, -250)] {
        for table in ["postings", "live_postings"] {
            sqlx::query(&format!(
                "INSERT INTO {table} (transfer_id, idx, owner, subaccount, asset, value) \
                 VALUES ('{}', ?, 7, 0, 1, ?)",
                "aa".repeat(32)
            ))
            .bind(idx)
            .bind(encode_storage_i128(value).to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }
    }
    sqlx::query(
        "INSERT INTO balance_projection (id, account, subaccount, asset, balance, debit_total, credit_total, watermark) \
         VALUES (1, 7, 0, 1, ?, ?, ?, 500)",
    )
    .bind(encode_storage_i128(-150).to_vec())
    .bind(encode_storage_i128(900).to_vec())
    .bind(encode_storage_i128(650).to_vec())
    .execute(&pool)
    .await
    .unwrap();

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();
    store
        .create_asset(Asset::new(AssetId::new(1), "USD", "$", 2))
        .await
        .unwrap();

    // The columns themselves: the magnitude is the figure with no sign, and the
    // direction column is what carries the side.
    let rows = sqlx::query(
        "SELECT idx, kuatia_i128_to_text(magnitude) AS m, direction FROM postings ORDER BY idx",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows[0].get::<String, _>("m"), "400");
    assert_eq!(rows[0].get::<i16, _>("direction"), 1);
    assert_eq!(rows[1].get::<String, _>("m"), "250");
    assert_eq!(rows[1].get::<i16, _>("direction"), 0);

    let point = sqlx::query(
        "SELECT kuatia_i128_to_text(balance_magnitude) AS m, balance_direction FROM balance_projection",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(point.get::<String, _>("m"), "150");
    assert_eq!(point.get::<i16, _>("balance_direction"), 0);

    // And the reading of those rows did not move.
    let mut live = store
        .get_postings_by_account(
            7,
            Some(0),
            PostingScope::Asset(&AssetId::new(1)),
            PostingFilter::Live,
        )
        .await
        .unwrap();
    live.sort_by_key(|p| p.id.index);
    assert_eq!(live[0].direction(), Direction::Credit);
    assert_eq!(live[0].amount.minor_units(), 400);
    assert_eq!(live[1].direction(), Direction::Debit);
    assert_eq!(live[1].amount.minor_units(), 250);

    assert_eq!(
        store
            .live_balances(&[(AccountId::new(7), AssetId::new(1))])
            .await
            .unwrap()[0]
            .minor_units(),
        150,
        "the grouped sum still nets the two sides"
    );
}

/// The hex literal the migration compares against is the encoding of zero. A
/// wrong digit would be wrong in the same way in the `CASE` and in the `CHECK`,
/// so the constraint proves nothing about it.
#[test]
fn the_zero_blob_literal_matches_the_codec() {
    let hex: String = encode_storage_i128(0)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(hex, "80000000000000000000000000000000");
}

/// Migration 017 adds the turnover pair and empties the cache points.
///
/// A posting needs no conversion of its own. An amount column already holds
/// the signed value, so a row stored negative comes back as a debit leg with
/// its magnitude. Only the projection changes shape, and its rows go because
/// the pair is `NOT NULL`. A zero would assert a turnover of zero at a
/// watermark where the real figure is unknown.
#[tokio::test]
async fn migration_017_adds_the_turnover_and_drops_the_cache_points() {
    let pool = new_pool().await;

    // The schema as it stood at 016: a projection with no turnover pair, and a
    // posting stored negative.
    for sql in [
        "CREATE TABLE balance_projection (id BIGINT NOT NULL, account BIGINT NOT NULL, \
         subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, balance BLOB NOT NULL, \
         watermark BIGINT NOT NULL, PRIMARY KEY (id))",
        "CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)",
        // Empty, and only so migration 020 has the tables it splits. This test
        // appends a cache point through the store afterwards, so 020 has to run.
        "CREATE TABLE postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value BLOB NOT NULL, PRIMARY KEY (transfer_id, idx))",
        "CREATE TABLE live_postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value BLOB NOT NULL, PRIMARY KEY (transfer_id, idx))",
        "CREATE TABLE _migrations (name TEXT PRIMARY KEY)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "013_value_date",
        "016_transfer_accounts_time",
        "019_live_cover_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO balance_projection (id, account, subaccount, asset, balance, watermark) \
         VALUES (1, 7, 0, 1, ?, 500)",
    )
    .bind(encode_storage_i128(-250).to_vec())
    .execute(&pool)
    .await
    .unwrap();

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    // The cache point is gone, so no row claims a turnover it never had.
    let left: i64 = sqlx::query("SELECT COUNT(*) AS n FROM balance_projection")
        .fetch_one(&pool)
        .await
        .unwrap()
        .get("n");
    assert_eq!(left, 0, "017 empties the projection");

    // And a fresh point round-trips all three amounts.
    store
        .create_asset(Asset::new(AssetId::new(1), "USD", "$", 2))
        .await
        .unwrap();
    let usd = Arc::new(Asset::new(AssetId::new(1), "USD", "$", 2));
    store
        .append_balance_projection(
            &AccountId::new(7),
            BalanceCachePoint {
                balance: internals::from_signed(Arc::clone(&usd), Cent::from(-250)),
                debit_total: money(AssetId::new(1), 900).into_debit(),
                credit_total: money(AssetId::new(1), 650).into_credit(),
                watermark: 700,
            },
        )
        .await
        .unwrap();
    let got = store
        .get_closest_balance_projections(&[(AccountId::new(7), AssetId::new(1))], i64::MAX)
        .await
        .unwrap()
        .remove(0)
        .unwrap();
    // All three columns hold a magnitude. The balance has a direction column
    // beside it, so -250 goes in as a debit of 250 and reads back as one. The
    // two turnover columns take their direction from their own name. A turnover
    // that came back negative would mean the write put a directed value in a
    // magnitude column, and nothing else would catch that.
    assert_eq!(got.point.balance.direction(), Direction::Debit);
    assert_eq!(got.point.balance.minor_units(), 250);
    assert_eq!(
        kuatia_types::internals::signed(&got.point.balance).minor_units(),
        -250,
        "a debit balance still folds as a negative value"
    );
    assert_eq!(got.point.debit_total.direction(), Direction::Debit);
    assert_eq!(got.point.debit_total.minor_units(), 900);
    assert_eq!(
        kuatia_types::internals::signed(&got.point.debit_total).minor_units(),
        -900,
        "a debit turnover points the way its column names"
    );
    assert_eq!(got.point.credit_total.direction(), Direction::Credit);
    assert_eq!(got.point.credit_total.minor_units(), 650);
}

/// A database created under 001, with no subaccount column, upgrades in place.
/// The 002 migration rebuilds the tables, and a row already stored defaults to
/// subaccount 0, the main account.
#[tokio::test]
async fn migration_upgrades_existing_rows_to_main_account() {
    let pool = new_pool().await;

    // Pre-002 schema: the tables 002 rebuilds, in their old (no-subaccount) shape.
    sqlx::query(
        "CREATE TABLE accounts (id BIGINT NOT NULL, version BIGINT NOT NULL, policy TEXT NOT NULL, flags INTEGER NOT NULL, book BIGINT NOT NULL, user_data TEXT NOT NULL, metadata TEXT NOT NULL, PRIMARY KEY (id, version))",
    )
    .execute(&pool)
    .await
    .unwrap();
    // 001 is pinned as applied below, so its `transfers` table has to exist:
    // a migration that alters it would otherwise fail against a fixture that
    // claims 001 already ran.
    sqlx::query(
        "CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, asset INTEGER NOT NULL, value TEXT NOT NULL, status SMALLINT NOT NULL, reservation BIGINT, PRIMARY KEY (transfer_id, idx))",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE INDEX idx_postings_owner ON postings(owner, asset, status)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE transfer_accounts (transfer_id TEXT NOT NULL, account_id BIGINT NOT NULL, PRIMARY KEY (transfer_id, account_id))",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE INDEX idx_xfer_acct ON transfer_accounts(account_id)")
        .execute(&pool)
        .await
        .unwrap();
    // The sagas table has existed since 001; seed it so the 009 ALTER (add the
    // kind column) has a table to run against on this full-chain upgrade.
    sqlx::query("CREATE TABLE sagas (id BIGINT PRIMARY KEY, data TEXT NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    // Legacy 001/002 schema carried a user_data JSON column; the 003 migration
    // drops it. Seed it with the value the old UserData type serialized to.
    let user_data = r#"{"d128":0,"d64":0,"d32":0}"#.to_string();
    let metadata =
        serde_json::to_string(&std::collections::BTreeMap::<String, String>::new()).unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, version, policy, flags, book, user_data, metadata) VALUES (5, 1, '\"NoOverdraft\"', 0, 0, $1, $2)",
    )
    .bind(user_data)
    .bind(metadata)
    .execute(&pool)
    .await
    .unwrap();
    // Record 001 as applied so migrate() only runs 002 against this schema.
    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO _migrations (name) VALUES ('001_init')")
        .execute(&pool)
        .await
        .unwrap();

    let store = SqlStore::new(pool);
    store.migrate().await.unwrap();

    // The pre-existing account is now the main account (subaccount 0).
    let got = store
        .get_accounts(&[AccountId::new(5)])
        .await
        .unwrap()
        .remove(0);
    assert_eq!(got.id, AccountId::new(5));
    assert!(got.id.is_main());
}

/// The 004 migration splits lifecycle state out of `postings` into the two
/// id-only index tables. An active posting, status 0, is backfilled into
/// `active_postings`. A reserved posting, status 1, goes into
/// `reserved_postings` with its token. The `status` column is dropped from
/// `postings`.
#[tokio::test]
async fn migration_004_backfills_index_tables() {
    let pool = new_pool().await;

    // Pre-004 postings schema (the shape 001->003 leave it): status + reservation.
    sqlx::query(
        "CREATE TABLE postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value TEXT NOT NULL, status SMALLINT NOT NULL, reservation BIGINT, PRIMARY KEY (transfer_id, idx))",
    )
    .execute(&pool)
    .await
    .unwrap();
    // One active (status 0) and one reserved (status 1, reservation 77) posting.
    sqlx::query("INSERT INTO postings (transfer_id, idx, owner, subaccount, asset, value, status, reservation) VALUES ('aa', 0, 1, 0, 1, '100', 0, NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO postings (transfer_id, idx, owner, subaccount, asset, value, status, reservation) VALUES ('bb', 0, 1, 0, 1, '200', 1, 77)")
        .execute(&pool)
        .await
        .unwrap();

    // A post-003 DB also has the accounts table (empty here).
    sqlx::query(
        "CREATE TABLE accounts (id BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, version BIGINT NOT NULL, policy TEXT NOT NULL, flags INTEGER NOT NULL, book BIGINT NOT NULL, metadata TEXT NOT NULL, PRIMARY KEY (id, subaccount, version))",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Record every migration except 004 as applied so migrate() runs only 004,
    // isolating its backfill. In particular 008 (which merges the index tables
    // into `live_postings`) is pinned as applied so it does not run and clobber
    // the active/reserved tables this test inspects.
    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "013_value_date",
        "016_transfer_accounts_time",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    // The active posting is now in active_postings, carrying a full row copy.
    let active = sqlx::query("SELECT transfer_id, owner, asset, value FROM active_postings")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(active.len(), 1);
    let a_tid: String = active[0].try_get("transfer_id").unwrap();
    let a_owner: i64 = active[0].try_get("owner").unwrap();
    let a_value: String = active[0].try_get("value").unwrap();
    assert_eq!(a_tid, "aa");
    assert_eq!(a_owner, 1);
    assert_eq!(a_value, "100");

    // The reserved posting is in reserved_postings with its data copy and token.
    let reserved = sqlx::query("SELECT transfer_id, value, reservation FROM reserved_postings")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(reserved.len(), 1);
    let r_tid: String = reserved[0].try_get("transfer_id").unwrap();
    let r_value: String = reserved[0].try_get("value").unwrap();
    let r_res: i64 = reserved[0].try_get("reservation").unwrap();
    assert_eq!(r_tid, "bb");
    assert_eq!(r_value, "200");
    assert_eq!(r_res, 77);

    // Both immutable rows survive; the status column is gone.
    let all = sqlx::query("SELECT transfer_id FROM postings")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert!(
        sqlx::query("SELECT status FROM postings")
            .fetch_all(&pool)
            .await
            .is_err()
    );
}

/// The 005 migration backfills `account_head` with the current version of each
/// account, which is the highest one. So a later read hits one row per account,
/// and scans no version history.
#[tokio::test]
async fn migration_005_backfills_account_head() {
    let pool = new_pool().await;

    // Pre-005 accounts schema (post-004 shape) with a versioned history:
    // account 1 has three versions, account 2 has one.
    sqlx::query(
        "CREATE TABLE accounts (id BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, version BIGINT NOT NULL, policy TEXT NOT NULL, flags INTEGER NOT NULL, book BIGINT NOT NULL, metadata TEXT NOT NULL, PRIMARY KEY (id, subaccount, version))",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (id, version) in [(1, 1), (1, 2), (1, 3), (2, 1)] {
        sqlx::query("INSERT INTO accounts (id, subaccount, version, policy, flags, book, metadata) VALUES ($1, 0, $2, '\"NoOverdraft\"', 0, 0, '{}')")
            .bind(id as i64)
            .bind(version as i64)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Record every migration except 005 as applied so migrate() runs only 005.
    // 008 and 011 are pinned as applied so they do not run against a DB whose
    // 004 index tables were never created.
    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "013_value_date",
        "016_transfer_accounts_time",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    // One head per account, each pointing at the highest version.
    let mut heads: Vec<(i64, i64)> = sqlx::query("SELECT id, version FROM account_head")
        .fetch_all(&pool)
        .await
        .unwrap()
        .iter()
        .map(|r| (r.try_get("id").unwrap(), r.try_get("version").unwrap()))
        .collect();
    heads.sort();
    assert_eq!(heads, vec![(1, 3), (2, 1)]);

    // The store reads the current version through the head.
    let acct = store
        .get_accounts(&[AccountId::new(1)])
        .await
        .unwrap()
        .remove(0);
    assert_eq!(acct.version, 3);
}

/// The 008 migration merges the two index tables into one `live_postings`
/// table. An active row is backfilled with `reservation` NULL, and a reserved
/// row keeps its token. The old `active_postings` and `reserved_postings`
/// tables are dropped.
#[tokio::test]
async fn migration_008_merges_live_postings() {
    let pool = new_pool().await;

    // Post-004 index tables with one active and one reserved posting.
    sqlx::query(
        "CREATE TABLE active_postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value TEXT NOT NULL, PRIMARY KEY (transfer_id, idx))",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE reserved_postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value TEXT NOT NULL, reservation BIGINT NOT NULL, PRIMARY KEY (transfer_id, idx))",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO active_postings (transfer_id, idx, owner, subaccount, asset, value) VALUES ('aa', 0, 1, 0, 1, '100')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO reserved_postings (transfer_id, idx, owner, subaccount, asset, value, reservation) VALUES ('bb', 0, 1, 0, 1, '200', 77)")
        .execute(&pool)
        .await
        .unwrap();

    // Record every migration except 008 as applied so migrate() runs only 008.
    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "013_value_date",
        "016_transfer_accounts_time",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    // The active row lands with reservation NULL, the reserved row keeps its token.
    let mut rows: Vec<(String, Option<i64>)> =
        sqlx::query("SELECT transfer_id, reservation FROM live_postings")
            .fetch_all(&pool)
            .await
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r.try_get("transfer_id").unwrap(),
                    r.try_get("reservation").unwrap(),
                )
            })
            .collect();
    rows.sort();
    assert_eq!(
        rows,
        vec![("aa".to_string(), None), ("bb".to_string(), Some(77))]
    );

    // The old index tables are gone.
    assert!(
        sqlx::query("SELECT 1 FROM active_postings")
            .fetch_all(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("SELECT 1 FROM reserved_postings")
            .fetch_all(&pool)
            .await
            .is_err()
    );
}

/// The 013 migration adds the value-date column, and a row that is already
/// there gets NULL. An entry booked before the column existed was valued on the
/// day it was booked.
#[tokio::test]
async fn migration_013_adds_value_date_as_null_for_existing_rows() {
    let pool = new_pool().await;

    // Post-012 shape: transfers without a value date.
    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO transfers (id, transfer, receipt, created_at, book) VALUES ('aa', '{}', '{}', 5, 0)")
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "016_transfer_accounts_time",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    SqlStore::new(pool.clone()).migrate().await.unwrap();

    let row = sqlx::query("SELECT value_date FROM transfers WHERE id = 'aa'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        row.try_get::<Option<i64>, _>("value_date")
            .unwrap()
            .is_none(),
        "an entry booked before the column existed carries no value date"
    );
}

/// The 016 migration gives every existing participation row the commit time of
/// its transfer. Without the backfill those rows would sit at zero, and a tail
/// read bounded by a watermark would miss them.
#[tokio::test]
async fn migration_016_backfills_the_participation_time() {
    let pool = new_pool().await;

    // Post-015 shape: participation rows with no time of their own.
    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0, value_date BIGINT)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE transfer_accounts (transfer_id TEXT NOT NULL, account_id BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, PRIMARY KEY (transfer_id, account_id, subaccount))")
        .execute(&pool)
        .await
        .unwrap();
    for (id, created_at) in [("aa", 70), ("bb", 90)] {
        sqlx::query("INSERT INTO transfers (id, transfer, receipt, created_at, book) VALUES ($1, '{}', '{}', $2, 0)")
            .bind(id)
            .bind(created_at as i64)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO transfer_accounts (transfer_id, account_id, subaccount) VALUES ($1, 1, 0)",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }

    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "013_value_date",
        "014_assets",
        "015_asset_code_unique",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    SqlStore::new(pool.clone()).migrate().await.unwrap();

    let rows =
        sqlx::query("SELECT transfer_id, created_at FROM transfer_accounts ORDER BY transfer_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    let times: Vec<i64> = rows
        .iter()
        .map(|r| r.try_get("created_at").unwrap())
        .collect();
    assert_eq!(times, vec![70, 90]);
}

/// The 012 migration drops the reservation column and leaves every live row
/// live. That covers a row that still carried a token. It was never consumed,
/// so it must stay spendable and it must still count toward the balance.
#[tokio::test]
async fn migration_012_drops_reservation_and_keeps_rows_live() {
    let pool = new_pool().await;

    // Post-011 shape: native blob amounts, reservation column still present.
    for ddl in [
        "CREATE TABLE postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value BLOB NOT NULL, PRIMARY KEY (transfer_id, idx))",
        "CREATE TABLE live_postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value BLOB NOT NULL, reservation BIGINT, PRIMARY KEY (transfer_id, idx))",
    ] {
        sqlx::query(ddl).execute(&pool).await.unwrap();
    }
    for (tid, value, reservation) in [("aa", 100i128, None), ("bb", 250i128, Some(77i64))] {
        sqlx::query("INSERT INTO live_postings (transfer_id, idx, owner, subaccount, asset, value, reservation) VALUES ($1, 0, 1, 0, 1, $2, $3)")
            .bind(tid)
            .bind(encoded(value))
            .bind(reservation)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Record every migration except 012 as applied so migrate() runs only 012.
    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "013_value_date",
        "016_transfer_accounts_time",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    assert!(
        sqlx::query("SELECT reservation FROM live_postings")
            .fetch_all(&pool)
            .await
            .is_err(),
        "the reservation column is gone"
    );

    // Both rows are still live, and the previously reserved one still sums in.
    let row = sqlx::query("SELECT COUNT(*) AS n, kuatia_i128_sum(value) AS s FROM live_postings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.try_get::<i64, _>("n").unwrap(), 2);
    assert_eq!(decoded(&row.try_get::<Vec<u8>, _>("s").unwrap()), 350);
}

/// The 011 migration rewrites the text amounts already stored into the native
/// blob encoding. It keeps their values, a negative one too, and the rest of
/// the row.
#[tokio::test]
async fn migration_011_converts_text_amounts() {
    let pool = new_pool().await;

    // Post-010 shape: money columns are still TEXT.
    for ddl in [
        "CREATE TABLE postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value TEXT NOT NULL, PRIMARY KEY (transfer_id, idx))",
        "CREATE TABLE live_postings (transfer_id TEXT NOT NULL, idx SMALLINT NOT NULL, owner BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, value TEXT NOT NULL, reservation BIGINT, PRIMARY KEY (transfer_id, idx))",
        "CREATE TABLE balance_projection (id BIGINT NOT NULL, account BIGINT NOT NULL, subaccount BIGINT NOT NULL DEFAULT 0, asset INTEGER NOT NULL, balance TEXT NOT NULL, watermark BIGINT NOT NULL, PRIMARY KEY (id))",
        "INSERT INTO postings (transfer_id, idx, owner, subaccount, asset, value) VALUES ('aa', 0, 1, 0, 1, '100')",
        "INSERT INTO postings (transfer_id, idx, owner, subaccount, asset, value) VALUES ('bb', 0, 1, 0, 1, '-250')",
        "INSERT INTO live_postings (transfer_id, idx, owner, subaccount, asset, value, reservation) VALUES ('aa', 0, 1, 0, 1, '100', 77)",
        "INSERT INTO balance_projection (id, account, subaccount, asset, balance, watermark) VALUES (1, 1, 0, 1, '-150', 5)",
    ] {
        sqlx::query(ddl).execute(&pool).await.unwrap();
    }

    // Record every migration except 011 as applied so migrate() runs only 011.
    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "012_drop_reservation",
        "013_value_date",
        "016_transfer_accounts_time",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    let rows = sqlx::query(
        "SELECT transfer_id, typeof(value) AS t, kuatia_i128_to_text(value) AS v FROM postings ORDER BY transfer_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let got: Vec<(String, String, String)> = rows
        .iter()
        .map(|r| {
            (
                r.try_get("transfer_id").unwrap(),
                r.try_get("t").unwrap(),
                r.try_get("v").unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("aa".to_string(), "blob".to_string(), "100".to_string()),
            ("bb".to_string(), "blob".to_string(), "-250".to_string()),
        ]
    );

    // The rest of the row survives, and the summing path reads the new column.
    let row = sqlx::query("SELECT reservation, kuatia_i128_sum(value) AS s FROM live_postings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.try_get::<i64, _>("reservation").unwrap(), 77);
    assert_eq!(decoded(&row.try_get::<Vec<u8>, _>("s").unwrap()), 100);

    let row =
        sqlx::query("SELECT kuatia_i128_to_text(balance) AS b, watermark FROM balance_projection")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.try_get::<String, _>("b").unwrap(), "-150");
    assert_eq!(row.try_get::<i64, _>("watermark").unwrap(), 5);
}

kuatia_storage::store_tests!(new_store);

/// The point of the schema: no identifier or payload column holds opaque
/// binary. A content-addressed id is stored as lower-case hex text, and a
/// structured payload as readable JSON text. So an audit can read a row in a
/// plain SQL client.
///
/// Amounts are the one exception. They are stored natively, so the database can
/// sum and order them (ADR-0013). `kuatia_i128_to_text` is how a client that
/// registered the money functions reads one back.
#[tokio::test]
async fn columns_store_hex_ids_and_json_text() {
    let pool = new_pool().await;
    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    let account = Account {
        id: AccountId::new(1),
        version: 1,
        flags: AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT,
        book: BookId(0),
        metadata: std::collections::BTreeMap::new(),
    };
    store.create_account(account).await.unwrap();

    let tid = TransferId([0xab; 32]);
    let posting = Posting::new(
        PostingId {
            transfer: tid,
            index: 0,
        },
        AccountId::new(1),
        money(AssetId::new(1), 100),
    );
    seed_live(&store, 0xab, &[posting]).await;

    // The 32-byte transfer id is stored as its 64-char lower-case hex form.
    let row = sqlx::query("SELECT transfer_id FROM postings")
        .fetch_one(&pool)
        .await
        .unwrap();
    let transfer_id: String = row.try_get("transfer_id").unwrap();
    assert_eq!(transfer_id, "ab".repeat(32));

    // The account payload is readable JSON text, not a blob.
    let row = sqlx::query("SELECT metadata FROM accounts")
        .fetch_one(&pool)
        .await
        .unwrap();
    let metadata: String = row.try_get("metadata").unwrap();
    assert!(
        serde_json::from_str::<serde_json::Value>(&metadata).is_ok(),
        "metadata should be JSON text, got: {metadata}"
    );

    // The magnitude is a 16-byte blob, still legible through the helper, and
    // the direction beside it is a plain integer.
    let row = sqlx::query(
        "SELECT typeof(magnitude) AS t, kuatia_i128_to_text(magnitude) AS v, direction AS d \
         FROM postings",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.try_get::<String, _>("t").unwrap(), "blob");
    assert_eq!(row.try_get::<String, _>("v").unwrap(), "100");
    assert_eq!(row.try_get::<i16, _>("d").unwrap(), 1);
}

/// The directed aggregate nets a debit against a credit, which is what makes
/// one grouped read the balance of an account.
#[tokio::test]
async fn directed_sum_folds_a_magnitude_and_a_direction() {
    let pool = new_pool().await;
    sqlx::query("CREATE TABLE amounts (m BLOB NOT NULL, d SMALLINT NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    for (magnitude, direction) in [(500i128, 1i16), (300, 0), (0, 1), (7, 0)] {
        sqlx::query("INSERT INTO amounts (m, d) VALUES ($1, $2)")
            .bind(encoded(magnitude))
            .bind(direction)
            .execute(&pool)
            .await
            .unwrap();
    }

    let row = sqlx::query("SELECT kuatia_i128_directed_sum(m, d) AS s FROM amounts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(decoded(&row.try_get::<Vec<u8>, _>("s").unwrap()), 193);

    let row = sqlx::query("SELECT kuatia_i128_directed_sum(m, d) AS s FROM amounts WHERE 1 = 0")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        decoded(&row.try_get::<Vec<u8>, _>("s").unwrap()),
        0,
        "an empty group is a real row and not NULL"
    );
}

/// A debit subtracts rather than negates, so the fold reaches the end of the
/// range on either side and raises there rather than wrapping.
#[tokio::test]
async fn directed_sum_overflows_loudly() {
    let pool = new_pool().await;
    sqlx::query("CREATE TABLE amounts (m BLOB NOT NULL, d SMALLINT NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        sqlx::query("INSERT INTO amounts (m, d) VALUES ($1, 0)")
            .bind(encoded(i128::MAX))
            .execute(&pool)
            .await
            .unwrap();
    }
    let err = match sqlx::query("SELECT kuatia_i128_directed_sum(m, d) AS s FROM amounts")
        .fetch_one(&pool)
        .await
    {
        Ok(_) => panic!("two debits of i128::MAX must not fold"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("i128"), "{err}");
}

/// A code the schema does not define is a corrupt row, and a negative
/// magnitude disagrees with the direction column beside it. Either one fails
/// the statement, because either one would otherwise count as a credit.
#[tokio::test]
async fn directed_sum_rejects_a_bad_row() {
    let pool = new_pool().await;
    sqlx::query("CREATE TABLE amounts (m BLOB NOT NULL, d)")
        .execute(&pool)
        .await
        .unwrap();
    for (magnitude, direction) in [(encoded(1), "2"), (encoded(1), "'Cr'"), (encoded(-1), "1")] {
        sqlx::query("DELETE FROM amounts")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(&format!(
            "INSERT INTO amounts (m, d) VALUES ($1, {direction})"
        ))
        .bind(magnitude)
        .execute(&pool)
        .await
        .unwrap();
        let err = match sqlx::query("SELECT kuatia_i128_directed_sum(m, d) AS s FROM amounts")
            .fetch_one(&pool)
            .await
        {
            Ok(_) => panic!("a direction of {direction} must not fold"),
            Err(e) => e.to_string(),
        };
        assert!(
            err.contains("direction") || err.contains("negative"),
            "{err}"
        );
    }
}

/// `kuatia_i128_abs` is what migration 020 splits a stored signed value with.
/// `i128::MIN` has no magnitude in range, so it fails rather than wrapping back
/// to itself.
#[tokio::test]
async fn abs_takes_a_magnitude_and_refuses_the_floor() {
    let pool = new_pool().await;
    for (value, expected) in [(-250i128, "250"), (400, "400"), (0, "0")] {
        let row = sqlx::query("SELECT kuatia_i128_to_text(kuatia_i128_abs($1)) AS v")
            .bind(encoded(value))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.try_get::<String, _>("v").unwrap(), expected);
    }
    let err = match sqlx::query("SELECT kuatia_i128_abs($1) AS v")
        .bind(encoded(i128::MIN))
        .fetch_one(&pool)
        .await
    {
        Ok(_) => panic!("the floor of the range has no magnitude in it"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("kuatia_i128_abs"), "{err}");
}

/// The selection read must seek the index rather than scan the bucket.
///
/// A record pins a query plan in prose, and nothing in the suite checked it, so
/// the index shape could drift without a failure. The whole predicate is an
/// equality prefix now, so the magnitude order comes out of the index and only
/// the two tie-break terms need a temporary B-tree.
#[tokio::test]
async fn the_cover_read_seeks_the_live_index() {
    let pool = new_pool().await;
    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    let row = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT transfer_id FROM live_postings \
         WHERE owner = 1 AND subaccount = 0 AND asset = 1 AND direction = 1 \
         ORDER BY magnitude DESC, transfer_id, idx LIMIT 64",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let detail: String = row.get("detail");
    assert!(
        detail.contains("idx_live_cover"),
        "the selection read must seek idx_live_cover: {detail}"
    );
    assert!(
        !detail.contains("SCAN live_postings"),
        "the selection read must not scan the table: {detail}"
    );
}

/// The 002 migration adds the subaccount column. A subaccount account and
/// posting round-trip through the schema, and stay distinct from the main
/// account.
#[tokio::test]
async fn subaccount_columns_round_trip() {
    let store = new_store().await;

    let sub = AccountId::with_sub(1, 7);
    store
        .create_account(Account::debit_must_not_exceed_credit(sub))
        .await
        .unwrap();
    // The main account (1, 0) is a separate record.
    store
        .create_account(Account::debit_must_not_exceed_credit(AccountId::new(1)))
        .await
        .unwrap();

    let got = store
        .get_accounts(std::slice::from_ref(&sub))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(got.id, sub);

    let posting = Posting::new(
        PostingId {
            transfer: TransferId([0xcd; 32]),
            index: 0,
        },
        sub,
        money(AssetId::new(1), 500),
    );
    seed_live(&store, 0xcd, &[posting]).await;

    // Filtering by the subaccount returns it; the main account holds nothing.
    let by_sub = store
        .get_postings_by_account(1, Some(7), PostingScope::All, PostingFilter::All)
        .await
        .unwrap();
    assert_eq!(by_sub.len(), 1);
    assert_eq!(by_sub[0].owner, sub);
    let by_main = store
        .get_postings_by_account(1, Some(0), PostingScope::All, PostingFilter::All)
        .await
        .unwrap();
    assert!(by_main.is_empty());
}

/// migrate() is idempotent, so a second run on the same database is a no-op.
#[tokio::test]
async fn migrate_is_idempotent() {
    kuatia_storage_sql::install_drivers().expect("install sqlite money functions");
    let pool = sqlx::any::AnyPoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let store = SqlStore::new(pool);
    store.migrate().await.unwrap();
    store.migrate().await.unwrap();
    store.migrate().await.unwrap();
}

/// The id-batch primitives chunk a large id set, so it never exceeds the
/// bind-parameter limit of the backend. SQLite caps a statement at 32766
/// variables. A batch larger than one chunk must be created, read and spent
/// exactly as a small one is. The consume SELECT and DELETE of the commit are
/// the chunked writes this guards.
#[tokio::test]
async fn id_batches_chunk_across_reads_and_commit() {
    const N: u16 = 9000;
    let store = new_store().await;

    let tid = TransferId([0xcd; 32]);
    let postings: Vec<Posting> = (0..N)
        .map(|i| {
            Posting::new(
                PostingId {
                    transfer: tid,
                    index: i,
                },
                AccountId::new(1),
                money(AssetId::new(1), 1),
            )
        })
        .collect();
    let ids: Vec<PostingId> = postings.iter().map(|p| p.id).collect();

    seed_live(&store, 0xcd, &postings).await;

    let states = store.get_posting_states(&ids).await.unwrap();
    assert_eq!(states.len(), N as usize);
    assert!(states.iter().all(|s| *s == PostingState::Live));
    assert_eq!(store.get_postings(&ids).await.unwrap().len(), N as usize);

    spend_live(&store, 0xce, &ids).await;

    let after = store.get_posting_states(&ids).await.unwrap();
    assert!(after.iter().all(|s| *s == PostingState::Spent));
}

fn encoded(value: i128) -> Vec<u8> {
    encode_storage_i128(value).to_vec()
}

fn decoded(bytes: &[u8]) -> i128 {
    let bytes: [u8; 16] = bytes.try_into().expect("a 16-byte amount");
    decode_storage_i128(&bytes)
}

/// The money scalars round-trip the full i128 range, which is what the 011
/// migration relies on to convert the old text columns.
#[tokio::test]
async fn money_scalars_round_trip() {
    let pool = new_pool().await;
    for v in [
        "0",
        "1",
        "-1",
        "170141183460469231731687303715884105727",
        "-170141183460469231731687303715884105728",
    ] {
        let row = sqlx::query("SELECT kuatia_i128_to_text(kuatia_i128_from_text($1)) AS t")
            .bind(v)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.try_get::<String, _>("t").unwrap(), v);
    }
}

/// The aggregate folds mixed signs exactly. An empty group sums to zero rather
/// than to SQL NULL, so a caller can decode the result unconditionally.
#[tokio::test]
async fn i128_sum_folds_and_handles_empty_group() {
    let pool = new_pool().await;
    sqlx::query("CREATE TABLE amounts (v BLOB NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    let values: Vec<i128> = vec![5, -3, 1_000_000_000_000_000_000_000, -7];
    for v in &values {
        sqlx::query("INSERT INTO amounts (v) VALUES ($1)")
            .bind(encoded(*v))
            .execute(&pool)
            .await
            .unwrap();
    }

    let row = sqlx::query("SELECT kuatia_i128_sum(v) AS s FROM amounts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        decoded(&row.try_get::<Vec<u8>, _>("s").unwrap()),
        values.iter().sum::<i128>()
    );

    let row = sqlx::query("SELECT kuatia_i128_sum(v) AS s FROM amounts WHERE 1 = 0")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(decoded(&row.try_get::<Vec<u8>, _>("s").unwrap()), 0);
}

/// The aggregate raises instead of a wrap. That property is what makes a sum in
/// SQL as safe as `Cent::checked_sum`.
#[tokio::test]
async fn i128_sum_overflows_loudly() {
    let pool = new_pool().await;
    sqlx::query("CREATE TABLE amounts (v BLOB NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        sqlx::query("INSERT INTO amounts (v) VALUES ($1)")
            .bind(encoded(i128::MAX))
            .execute(&pool)
            .await
            .unwrap();
    }
    let err = match sqlx::query("SELECT kuatia_i128_sum(v) AS s FROM amounts")
        .fetch_one(&pool)
        .await
    {
        Ok(_) => panic!("summing past i128::MAX should fail"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("i128"), "{err}");
}

/// A value that is not a 16-byte amount fails the statement, and the aggregate
/// skips none. So a corrupt row can never silently change a balance.
#[tokio::test]
async fn i128_sum_rejects_non_amount() {
    let pool = new_pool().await;
    let err = match sqlx::query("SELECT kuatia_i128_sum(x) AS s FROM (SELECT 'abc' AS x)")
        .fetch_one(&pool)
        .await
    {
        Ok(_) => panic!("a text argument should fail"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("16-byte"), "{err}");
}

/// The storage encoding is order-preserving, so the byte-wise BLOB comparison
/// of SQLite orders amounts numerically. The text columns could not do that
/// (ADR-0006), and it is the reason the encoding flips the sign bit.
#[tokio::test]
async fn blob_order_matches_numeric_order() {
    let pool = new_pool().await;
    sqlx::query("CREATE TABLE amounts (v BLOB NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    for v in [7i128, -9, 0, i128::MAX, i128::MIN, -1, 1] {
        sqlx::query("INSERT INTO amounts (v) VALUES ($1)")
            .bind(encoded(v))
            .execute(&pool)
            .await
            .unwrap();
    }
    let ordered: Vec<i128> =
        sqlx::query("SELECT kuatia_i128_to_text(v) AS t FROM amounts ORDER BY v")
            .fetch_all(&pool)
            .await
            .unwrap()
            .iter()
            .map(|r| r.try_get::<String, _>("t").unwrap().parse().unwrap())
            .collect();
    let mut expected = ordered.clone();
    expected.sort();
    assert_eq!(ordered, expected);
    assert_eq!(ordered.first(), Some(&i128::MIN));
    assert_eq!(ordered.last(), Some(&i128::MAX));
}

/// Amounts are stored at full i128 width, so a value past the i64 backing
/// round-trips through the store under the `i128` feature.
#[cfg(feature = "i128")]
#[tokio::test]
async fn value_beyond_i64_round_trips() {
    use kuatia_types::internals::Cent;
    use std::str::FromStr;

    let store = new_store().await;
    let value = Cent::from_str("170141183460469231731687303715884105727").unwrap();
    let posting = Posting::new(
        PostingId {
            transfer: TransferId([0x5c; 32]),
            index: 0,
        },
        AccountId::new(1),
        money(AssetId::new(1), value),
    );
    seed_live(&store, 0x5c, std::slice::from_ref(&posting)).await;

    let got = store.get_postings(&[posting.id]).await.unwrap();
    assert_eq!(got[0].amount.minor_units(), value.minor_units());
    assert_eq!(
        store
            .live_balances(&[(AccountId::new(1), AssetId::new(1))])
            .await
            .unwrap()
            .remove(0)
            .minor_units(),
        value.minor_units()
    );
}

/// The tail read of the balance cache seeks the participation index rather than
/// scanning an account's whole history. That is what migration 016 is for, so
/// assert the plan and not only the column.
#[tokio::test]
async fn the_tail_read_seeks_the_participation_index() {
    let pool = new_pool().await;
    SqlStore::new(pool.clone()).migrate().await.unwrap();
    let plan = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT t.transfer, t.receipt, t.created_at \
         FROM transfers t INNER JOIN transfer_accounts ta ON t.id = ta.transfer_id \
         WHERE ta.account_id = 1 AND ta.subaccount = 0 AND ta.created_at >= 5 \
         ORDER BY ta.created_at",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let detail: String = plan
        .iter()
        .map(|r| r.try_get::<String, _>("detail").unwrap())
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(
        detail.contains("idx_xfer_acct_time"),
        "the tail read must seek the participation index, got: {detail}"
    );
}

/// The value-date window is a SQL predicate, and not a filter applied after the
/// load. So it has to behave the same as the in-memory backend. An entry with
/// no value date sits outside an explicit window, and not inside every one.
#[tokio::test]
async fn value_date_window_filters_in_sql() {
    let pool = new_pool().await;
    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();
    store
        .create_account(Account::new(AccountId::new(1)))
        .await
        .unwrap();

    for (tag, day) in [(1u8, Some(18u32)), (2, Some(20)), (3, Some(22)), (4, None)] {
        let tid = TransferId([tag; 32]);
        let value_date = day.map(|d| ValueDate::new(2026, 11, d).unwrap());
        let mut builder = EnvelopeBuilder::new().creates(vec![NewPosting {
            owner: AccountId::new(1),
            amount: money(AssetId::new(1), 10),
            payer: None,
        }]);
        if let Some(date) = value_date {
            builder = builder.value_date(date);
        }
        let envelope = builder.build();
        let create = vec![Posting::new(
            PostingId {
                transfer: tid,
                index: 0,
            },
            AccountId::new(1),
            money(AssetId::new(1), 10),
        )];
        let involved = [AccountId::new(1)];
        let outcome = store
            .commit_envelope(CommitRequest {
                transfer_id: tid,
                consume: &[],
                create: &create,
                record: TransferRecord {
                    envelope,
                    receipt: Receipt { transfer_id: tid },
                    created_at: 1000,
                    canonical_version: None,
                },
                involved: &involved,
                event: LedgerEvent {
                    seq: 0,
                    timestamp: 1000,
                    kind: LedgerEventKind::TransferCommitted { transfer_id: tid },
                },
            })
            .await
            .unwrap();
        assert!(matches!(outcome, CommitOutcome::Committed(_)));
    }

    let page = store
        .query_transfers(&TransferQuery {
            account: Some(1),
            from_value_date: Some(ValueDate::new(2026, 11, 19).unwrap()),
            to_value_date: Some(ValueDate::new(2026, 11, 22).unwrap()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page.total, 1, "only the entry valued on the 20th");
    assert_eq!(
        page.items[0].envelope.value_date(),
        Some(ValueDate::new(2026, 11, 20).unwrap())
    );

    // The column is written at commit, so the database can answer without
    // reading the envelope JSON back.
    let row = sqlx::query("SELECT COUNT(*) AS n FROM transfers WHERE value_date IS NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.try_get::<i64, _>("n").unwrap(), 1);
}

/// The 018 migration adds the canonical-version column, and a row that is
/// already there gets NULL.
///
/// The version byte is part of the hash preimage, so a recompute is only
/// meaningful against the version that wrote the row. A row written before this
/// column cannot say which version it used, and a default of the current one
/// would assert something false about it. The audit walk reads NULL as
/// unverifiable rather than tampered (ADR-0031).
#[tokio::test]
async fn migration_018_adds_the_canonical_version_as_null_for_existing_rows() {
    let pool = new_pool().await;

    sqlx::query("CREATE TABLE transfers (id TEXT PRIMARY KEY, transfer TEXT NOT NULL, receipt TEXT NOT NULL, created_at BIGINT NOT NULL DEFAULT 0, book BIGINT NOT NULL DEFAULT 0, value_date BIGINT)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO transfers (id, transfer, receipt, created_at, book) VALUES ('bb', '{}', '{}', 5, 0)")
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("CREATE TABLE _migrations (name TEXT PRIMARY KEY)")
        .execute(&pool)
        .await
        .unwrap();
    for m in [
        "001_init",
        "002_subaccounts",
        "003_drop_user_data",
        "004_index_tables",
        "005_account_head",
        "006_drop_policy",
        "007_balance_projection",
        "008_live_postings",
        "009_saga_kind",
        "010_drop_sagas",
        "011_native_amounts",
        "012_drop_reservation",
        "013_value_date",
        "016_transfer_accounts_time",
        "017_turnover",
        "019_live_cover_index",
        "020_magnitude_and_direction",
        "021_live_cover_direction_index",
    ] {
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(m)
            .execute(&pool)
            .await
            .unwrap();
    }

    SqlStore::new(pool.clone()).migrate().await.unwrap();

    let row = sqlx::query("SELECT canonical_version FROM transfers WHERE id = 'bb'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        row.try_get::<Option<i16>, _>("canonical_version")
            .unwrap()
            .is_none(),
        "a row written before the column records no version"
    );

    // A row written after it carries the version that wrote it.
    sqlx::query("INSERT INTO transfers (id, transfer, receipt, created_at, book, canonical_version) VALUES ('cc', '{}', '{}', 6, 0, 6)")
        .execute(&pool)
        .await
        .unwrap();
    let row = sqlx::query("SELECT canonical_version FROM transfers WHERE id = 'cc'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        row.try_get::<Option<i16>, _>("canonical_version").unwrap(),
        Some(6)
    );
}

/// Migration 021 indexes the live set for a selection read.
///
/// The read is an equality on the side, an order on the magnitude and a limit
/// (ADR-0037), and `idx_live_owner` answers none of the three, so without this
/// index the engine sorts the whole account bucket and the limit stops nothing.
/// The schema is the only place that can guard the index, so this asserts its
/// columns and their order, and that a second run changes nothing.
#[tokio::test]
async fn migration_021_indexes_the_live_set_for_cover() {
    let pool = new_pool().await;
    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();
    store.migrate().await.unwrap();

    let row = sqlx::query(
        "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = 'idx_live_cover'",
    )
    .fetch_one(&pool)
    .await
    .expect("idx_live_cover exists after migrate");
    let sql: String = row.get::<String, _>("sql");
    assert!(
        sql.contains("live_postings(owner, subaccount, asset, direction, magnitude DESC)"),
        "unexpected index definition: {sql}"
    );

    let applied: i64 = sqlx::query(
        "SELECT COUNT(*) AS n FROM _migrations WHERE name = '021_live_cover_direction_index'",
    )
    .fetch_one(&pool)
    .await
    .unwrap()
    .get("n");
    assert_eq!(applied, 1, "a second migrate() must record nothing new");
}
