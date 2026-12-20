#![allow(missing_docs)]
#![cfg(feature = "test-postgres")]

//! PostgreSQL conformance run.
//!
//! The same `store_tests!` suite the SQLite backend passes, driven against a
//! real PostgreSQL instance. So the Postgres-only code paths run for real: the
//! `FOR UPDATE` row locks behind `lock_clause`, and the `ON CONFLICT` upserts.
//! Point `DATABASE_URL` at a Postgres database to run it, and the CI
//! `Test (PostgreSQL)` job supplies one.
//!
//! Unlike `sqlite::memory:`, where every pool is its own fresh database, all
//! tests here share one Postgres database, and the conformance tests reuse
//! fixed ids. So each store gets its own uniquely-named schema. The pool is
//! also pinned to a single connection. That is what makes the session
//! `search_path` set below last for the whole life of the store.

use std::sync::atomic::{AtomicU64, Ordering};

use kuatia_storage::store::PostingStore;
use kuatia_storage::store_tests::seed_live;
use kuatia_storage_sql::SqlStore;
use kuatia_types::*;
use sqlx::{Any, Pool, Row};

static SCHEMA_SEQ: AtomicU64 = AtomicU64::new(0);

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

async fn new_store() -> SqlStore {
    new_store_with_pool().await.0
}

async fn new_store_with_pool() -> (SqlStore, Pool<Any>) {
    kuatia_storage_sql::install_drivers().expect("install drivers");
    let url = std::env::var("DATABASE_URL")
        .expect("DATABASE_URL must point at a PostgreSQL instance for this suite");

    // One connection per store so the session-level `search_path` set below
    // survives across every query the store issues.
    let pool: Pool<Any> = sqlx::any::AnyPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();

    // Isolate each store in its own schema: the conformance tests reuse fixed
    // ids, so a shared schema would collide across tests.
    let n = SCHEMA_SEQ.fetch_add(1, Ordering::Relaxed);
    let schema = format!("conformance_{n}");
    for stmt in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
        format!("SET search_path TO {schema}"),
    ] {
        sqlx::query(&stmt).execute(&pool).await.unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();
    (store, pool)
}

kuatia_storage::store_tests!(new_store);

/// A magnitude is stored as native `NUMERIC` and not text, with a `SMALLINT`
/// direction beside it, and the pair round-trips through the store. The type
/// assertion is the point. Under `sqlx::Any` an uncast `NUMERIC` fails the whole
/// row, so this also proves that every money `SELECT` goes through
/// `Dialect::money_read` (ADR-0013).
#[tokio::test]
async fn amount_columns_are_numeric() {
    let (store, pool) = new_store_with_pool().await;
    let posting = Posting::new(
        PostingId {
            transfer: TransferId([0x3f; 32]),
            index: 0,
        },
        AccountId::new(1),
        money(AssetId::new(1), 4321).into_debit(),
    );
    seed_live(&store, 0x3f, std::slice::from_ref(&posting)).await;

    let got = store.get_postings(&[posting.id]).await.unwrap();
    assert_eq!(got[0].direction(), Direction::Debit);
    assert_eq!(got[0].amount.minor_units(), 4321);
    let raw =
        sqlx::query("SELECT CAST(magnitude AS TEXT) AS m, direction FROM postings WHERE owner = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        raw.try_get::<String, _>("m").unwrap(),
        "4321",
        "the column keeps a magnitude, with no sign in it"
    );
    assert_eq!(raw.try_get::<i16, _>("direction").unwrap(), 0);
    let balance = store
        .live_balances(&[(AccountId::new(1), AssetId::new(1))])
        .await
        .unwrap()
        .remove(0);
    assert_eq!(balance.direction(), Direction::Debit);
    assert_eq!(
        kuatia_types::internals::signed(&balance).minor_units(),
        -4321,
        "the grouped sum keeps the directed value"
    );

    for (table, column) in [
        ("postings", "magnitude"),
        ("live_postings", "magnitude"),
        ("balance_projection", "balance_magnitude"),
    ] {
        let row = sqlx::query(
            "SELECT data_type FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = $1 AND column_name = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            row.try_get::<String, _>("data_type").unwrap(),
            "numeric",
            "{table}.{column}"
        );
    }

    for (table, column) in [
        ("postings", "direction"),
        ("live_postings", "direction"),
        ("balance_projection", "balance_direction"),
    ] {
        let row = sqlx::query(
            "SELECT data_type FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = $1 AND column_name = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            row.try_get::<String, _>("data_type").unwrap(),
            "smallint",
            "{table}.{column}"
        );
    }
}

/// The 013 migration adds the value-date column, and a row that is already
/// there gets NULL. An entry booked before the column existed was valued on the
/// day it was booked.
#[tokio::test]
async fn migration_013_adds_value_date_as_null_for_existing_rows() {
    let (_store, pool) = new_store_with_pool().await;

    for stmt in [
        "ALTER TABLE transfers DROP COLUMN value_date",
        "INSERT INTO transfers (id, transfer, receipt, created_at, book) VALUES ('aa', '{}', '{}', 5, 0)",
        "DELETE FROM _migrations WHERE name = '013_value_date'",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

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

/// The 012 migration drops the reservation column and leaves every live row
/// live. That covers a row that still carried a token. It was never consumed,
/// so it must stay spendable and it must still count toward the balance.
#[tokio::test]
async fn migration_012_drops_reservation_and_keeps_rows_live() {
    let (_store, pool) = new_store_with_pool().await;

    // Put the column back, with a reserved row in it, then replay 012 alone.
    for stmt in [
        "ALTER TABLE live_postings ADD COLUMN reservation BIGINT",
        "INSERT INTO live_postings (transfer_id, idx, owner, subaccount, asset, magnitude, direction, reservation) VALUES ('aa', 0, 1, 0, 1, 100, 1, NULL)",
        "INSERT INTO live_postings (transfer_id, idx, owner, subaccount, asset, magnitude, direction, reservation) VALUES ('bb', 0, 1, 0, 1, 250, 1, 77)",
        "DELETE FROM _migrations WHERE name = '012_drop_reservation'",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    let columns = sqlx::query(
        "SELECT column_name FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'live_postings' \
         AND column_name = 'reservation'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(columns.is_empty(), "the reservation column is gone");

    // Both rows are still live, and the previously reserved one still sums in.
    let row = sqlx::query(
        "SELECT COUNT(*) AS n, \
         CAST(SUM(CASE WHEN direction = 0 THEN -magnitude ELSE magnitude END) AS TEXT) AS s \
         FROM live_postings",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.try_get::<i64, _>("n").unwrap(), 2);
    assert_eq!(row.try_get::<String, _>("s").unwrap(), "350");
}

/// The 011 migration rewrites the text amounts already stored into `NUMERIC`,
/// and it keeps their values, a negative one too.
///
/// Migration 020 renamed the column and split its sign off, so the rollback has
/// to undo that first: 011 knows nothing of a magnitude or a direction, and a
/// replay of it alone would find no column to convert.
#[tokio::test]
async fn migration_011_converts_text_amounts() {
    let (_store, pool) = new_store_with_pool().await;

    // Roll 020 back, then the money columns back to their pre-011 text form,
    // with rows in them, then replay 011, 020 and 021.
    for stmt in [
        "ALTER TABLE postings DROP CONSTRAINT postings_magnitude_nonneg",
        "ALTER TABLE postings DROP CONSTRAINT postings_direction_valid",
        "ALTER TABLE live_postings DROP CONSTRAINT live_postings_magnitude_nonneg",
        "ALTER TABLE live_postings DROP CONSTRAINT live_postings_direction_valid",
        "ALTER TABLE balance_projection DROP CONSTRAINT balance_projection_magnitudes_nonneg",
        "ALTER TABLE balance_projection DROP CONSTRAINT balance_projection_direction_valid",
        "ALTER TABLE postings RENAME COLUMN magnitude TO value",
        "ALTER TABLE live_postings RENAME COLUMN magnitude TO value",
        "ALTER TABLE balance_projection RENAME COLUMN balance_magnitude TO balance",
        "UPDATE postings SET value = -value WHERE direction = 0",
        "UPDATE live_postings SET value = -value WHERE direction = 0",
        "UPDATE balance_projection SET balance = -balance WHERE balance_direction = 0",
        "ALTER TABLE postings DROP COLUMN direction",
        "ALTER TABLE live_postings DROP COLUMN direction",
        "ALTER TABLE balance_projection DROP COLUMN balance_direction",
        "ALTER TABLE postings ALTER COLUMN value TYPE TEXT USING value::text",
        "ALTER TABLE live_postings ALTER COLUMN value TYPE TEXT USING value::text",
        "ALTER TABLE balance_projection ALTER COLUMN balance TYPE TEXT USING balance::text",
        "INSERT INTO postings (transfer_id, idx, owner, subaccount, asset, value) VALUES ('aa', 0, 1, 0, 1, '100')",
        "INSERT INTO postings (transfer_id, idx, owner, subaccount, asset, value) VALUES ('bb', 0, 1, 0, 1, '-250')",
        "DELETE FROM _migrations WHERE name IN ('011_native_amounts', '020_magnitude_and_direction', '021_live_cover_direction_index')",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }

    let store = SqlStore::new(pool.clone());
    store.migrate().await.unwrap();

    let rows = sqlx::query(
        "SELECT CAST(magnitude AS TEXT) AS v, direction FROM postings ORDER BY transfer_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let got: Vec<(String, i16)> = rows
        .iter()
        .map(|r| (r.try_get("v").unwrap(), r.try_get("direction").unwrap()))
        .collect();
    assert_eq!(
        got,
        vec![("100".to_string(), 1i16), ("250".to_string(), 0)],
        "011 keeps the value, and 020 splits the sign off it"
    );

    let row = sqlx::query(
        "SELECT data_type FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'postings' AND column_name = 'magnitude'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.try_get::<String, _>("data_type").unwrap(), "numeric");
}
