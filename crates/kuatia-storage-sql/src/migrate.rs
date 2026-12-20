//! Schema migrations. Idempotent: a `_migrations` ledger records what has been
//! applied, so a second run is a no-op.

use kuatia_storage::error::StoreError;
use sqlx::Row;

use crate::SqlStore;
use crate::dialect::Dialect;

/// One migration's body. Most are the same DDL on both backends; the ones that
/// touch a money column cannot be, because the native types differ (ADR-0013).
enum Migration {
    /// The same statements on every backend.
    Shared(&'static str),
    /// One body per backend.
    PerDialect {
        /// Applied against PostgreSQL.
        postgres: &'static str,
        /// Applied against SQLite.
        sqlite: &'static str,
    },
}

impl Migration {
    fn body(&self, dialect: Dialect) -> &'static str {
        match self {
            Self::Shared(sql) => sql,
            Self::PerDialect { postgres, sqlite } => match dialect {
                Dialect::Postgres => postgres,
                Dialect::Sqlite => sqlite,
            },
        }
    }
}

impl SqlStore {
    /// Run database migrations. Idempotent: a `_migrations` ledger records what
    /// has been applied, so a second run is a no-op. Identifier and payload
    /// columns are text, which keeps a row legible for an audit:
    /// content-addressed ids as hex `TEXT`, JSON payloads as their `TEXT`
    /// serialization. Amounts are stored natively instead, so their DDL differs
    /// by backend (ADR-0013).
    ///
    /// On SQLite this first checks that the money functions are installed.
    /// [`install_drivers`](crate::install_drivers) has to run before the pool
    /// connects. A pool built without it would otherwise fail with a bare "no
    /// such function" partway through a migration.
    pub async fn migrate(&self) -> Result<(), StoreError> {
        if self.dialect == Dialect::Sqlite {
            // One statement names every money function, so a missing
            // installation fails when this prepares. The value is checked as
            // well, because the direction codes live in Rust, in a PostgreSQL
            // `CASE` and behind this FFI boundary, and nothing but this
            // compares the three. A debit of one that does not come back as -1
            // would otherwise invert every balance in production.
            let row = sqlx::query(
                "SELECT kuatia_i128_to_text(kuatia_i128_directed_sum(\
                   kuatia_i128_abs(kuatia_i128_from_text('-1')), 0)) AS probe",
            )
            .fetch_one(&self.pool)
            .await
            .map_err(|e| {
                StoreError::Misconfigured(format!(
                    "the SQLite money functions are missing on this connection ({e}); call \
                     kuatia_storage_sql::install_drivers() before connecting the pool"
                ))
            })?;
            let probe: String = row
                .try_get("probe")
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            if probe != "-1" {
                return Err(StoreError::Misconfigured(format!(
                    "the SQLite money functions disagree with Direction: a debit of one summed \
                     to {probe} instead of -1"
                )));
            }
        }

        sqlx::query("CREATE TABLE IF NOT EXISTS _migrations (name TEXT PRIMARY KEY)")
            .execute(&self.pool)
            .await
            .map_err(|e| StoreError::Internal(e.to_string()))?;

        let migrations: &[(&str, Migration)] = &[
            (
                "001_init",
                Migration::Shared(include_str!("migrations/001_init.sql")),
            ),
            (
                "002_subaccounts",
                Migration::Shared(include_str!("migrations/002_subaccounts.sql")),
            ),
            (
                "003_drop_user_data",
                Migration::Shared(include_str!("migrations/003_drop_user_data.sql")),
            ),
            (
                "004_index_tables",
                Migration::Shared(include_str!("migrations/004_index_tables.sql")),
            ),
            (
                "005_account_head",
                Migration::Shared(include_str!("migrations/005_account_head.sql")),
            ),
            (
                "006_drop_policy",
                Migration::Shared(include_str!("migrations/006_drop_policy.sql")),
            ),
            (
                "007_balance_projection",
                Migration::Shared(include_str!("migrations/007_balance_projection.sql")),
            ),
            (
                "008_live_postings",
                Migration::Shared(include_str!("migrations/008_live_postings.sql")),
            ),
            (
                "009_saga_kind",
                Migration::Shared(include_str!("migrations/009_saga_kind.sql")),
            ),
            (
                "010_drop_sagas",
                Migration::Shared(include_str!("migrations/010_drop_sagas.sql")),
            ),
            (
                "011_native_amounts",
                Migration::PerDialect {
                    postgres: include_str!("migrations/011_native_amounts.postgres.sql"),
                    sqlite: include_str!("migrations/011_native_amounts.sqlite.sql"),
                },
            ),
            (
                "012_drop_reservation",
                Migration::Shared(include_str!("migrations/012_drop_reservation.sql")),
            ),
            (
                "013_value_date",
                Migration::Shared(include_str!("migrations/013_value_date.sql")),
            ),
            (
                "014_assets",
                Migration::Shared(include_str!("migrations/014_assets.sql")),
            ),
            (
                "015_asset_code_unique",
                Migration::Shared(include_str!("migrations/015_asset_code_unique.sql")),
            ),
            (
                "016_transfer_accounts_time",
                Migration::Shared(include_str!("migrations/016_transfer_accounts_time.sql")),
            ),
            (
                "017_turnover",
                Migration::PerDialect {
                    postgres: include_str!("migrations/017_turnover.postgres.sql"),
                    sqlite: include_str!("migrations/017_turnover.sqlite.sql"),
                },
            ),
            (
                "018_canonical_version",
                Migration::Shared(include_str!("migrations/018_canonical_version.sql")),
            ),
            (
                "019_live_cover_index",
                Migration::Shared(include_str!("migrations/019_live_cover_index.sql")),
            ),
            (
                "020_magnitude_and_direction",
                Migration::PerDialect {
                    postgres: include_str!("migrations/020_magnitude_and_direction.postgres.sql"),
                    sqlite: include_str!("migrations/020_magnitude_and_direction.sqlite.sql"),
                },
            ),
            (
                "021_live_cover_direction_index",
                Migration::Shared(include_str!(
                    "migrations/021_live_cover_direction_index.sql"
                )),
            ),
        ];

        for (name, migration) in migrations {
            let applied = sqlx::query("SELECT 1 FROM _migrations WHERE name = $1")
                .bind(*name)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;
            if applied.is_some() {
                continue;
            }

            // Apply every statement and record the migration in one transaction,
            // so a crash mid-migration rolls back cleanly and the migration is
            // retried as a whole. Migration 004 drops and rebuilds `postings`;
            // without the transaction a partial apply would leave the schema in a
            // state the migration cannot be re-run against. Both SQLite and
            // PostgreSQL support transactional DDL.
            let mut tx = self
                .pool
                .begin()
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;

            for statement in migration.body(self.dialect).split(';') {
                let trimmed = statement.trim();
                if !trimmed.is_empty() {
                    sqlx::query(trimmed)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| StoreError::Internal(e.to_string()))?;
                }
            }

            sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
                .bind(*name)
                .execute(&mut *tx)
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;

            tx.commit()
                .await
                .map_err(|e| StoreError::Internal(e.to_string()))?;
        }
        Ok(())
    }
}
