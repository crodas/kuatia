//! The SQL dialect seam: the one place the SQLite/PostgreSQL divergence lives.
//!
//! Resolved once at construction from the connection URL of the pool, with no
//! query. So the write paths read a plain enum, and nothing probes the backend
//! again. A third backend becomes a new variant here, and not an edit across
//! every `impl`.

use sqlx::{Any, Pool};

/// Which SQL backend a [`SqlStore`](crate::SqlStore) talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// PostgreSQL: supports the `SELECT ... FOR UPDATE` row lock.
    Postgres,
    /// SQLite: no `FOR UPDATE`; it serializes writers itself.
    Sqlite,
}

impl Dialect {
    /// Resolve the dialect from the URL scheme of the pool connection.
    /// Synchronous, and issues no query. Anything that is not `sqlite` counts
    /// as PostgreSQL, which is what the earlier runtime probe did: it
    /// classified any non-SQLite backend as Postgres.
    pub(crate) fn from_pool(pool: &Pool<Any>) -> Self {
        match pool.connect_options().database_url.scheme() {
            "sqlite" => Self::Sqlite,
            _ => Self::Postgres,
        }
    }

    /// The placeholder that binds an amount, as it must appear in the SQL.
    ///
    /// PostgreSQL stores amounts as `NUMERIC(39,0)`, and the value arrives as
    /// text, because the `Any` driver has no numeric kind. So the cast is
    /// needed and not cosmetic: `text` to `numeric` is explicit-only in
    /// `pg_cast`, and a bare placeholder is rejected. SQLite binds the 16-byte
    /// encoding straight into a `BLOB`.
    pub(crate) fn money_bind(self, n: u32) -> String {
        match self {
            Self::Postgres => format!("CAST(${n} AS NUMERIC)"),
            Self::Sqlite => format!("${n}"),
        }
    }

    /// How an amount column must be named in a `SELECT` list.
    ///
    /// The cast is mandatory on PostgreSQL, and not only so the value parses.
    /// `AnyRow` converts the type of every column before any of them is read,
    /// and it has no mapping for `NUMERIC`. So one uncast amount fails the
    /// whole row, even when nothing reads it.
    pub(crate) fn money_read(self, col: &str) -> String {
        match self {
            Self::Postgres => format!("CAST({col} AS TEXT) AS {col}"),
            Self::Sqlite => col.to_string(),
        }
    }

    /// An exact sum over an amount column, as a `SELECT` list entry.
    ///
    /// Both sides are exact and neither wraps. `NUMERIC` is arbitrary
    /// precision, and `kuatia_i128_sum` accumulates with `i128::checked_add`
    /// and raises instead of an overflow. `COALESCE` and the zero-for-no-rows
    /// of the aggregate make an empty group a real row, so a caller never has
    /// to special-case `NULL`.
    pub(crate) fn money_sum(self, col: &str) -> String {
        match self {
            Self::Postgres => format!("CAST(COALESCE(SUM({col}), 0) AS TEXT)"),
            Self::Sqlite => format!("kuatia_i128_sum({col})"),
        }
    }

    /// The `SELECT` list [`row_to_posting`](crate::row::row_to_posting) reads.
    /// Spelled out rather than `*` because the amount column needs
    /// [`money_read`](Self::money_read); the six columns are shared by
    /// `postings` and `live_postings`. The explicit column list for a posting
    /// read. It covers the asset definition joined from the registry, because a
    /// posting carries an amount and an amount carries its asset. Pair it with
    /// [`joined`](crate::posting::joined).
    pub(crate) fn posting_columns(self) -> String {
        format!(
            "transfer_id, idx, owner, subaccount, asset, assets.data AS asset_def, {}",
            self.money_read("value")
        )
    }

    /// The clause appended to a `SELECT` that takes a pessimistic row lock. It
    /// is ` FOR UPDATE` on Postgres, and empty on SQLite, which has no such
    /// clause and serializes writers itself.
    pub(crate) fn lock_clause(self) -> &'static str {
        match self {
            Self::Postgres => " FOR UPDATE",
            Self::Sqlite => "",
        }
    }
}
