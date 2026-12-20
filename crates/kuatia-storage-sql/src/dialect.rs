//! The SQL dialect seam: the one place the SQLite/PostgreSQL divergence lives.
//!
//! Resolved once at construction from the connection URL of the pool, with no
//! query. So the write paths read a plain enum, and nothing probes the backend
//! again. A third backend becomes a new variant here, and not an edit across
//! every `impl`.

use kuatia_types::Direction;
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

    /// How a direction is stored: `0` is a debit and `1` is a credit, which is
    /// the declaration order of [`Direction`].
    ///
    /// Written here one time. A second copy of this mapping in the PostgreSQL
    /// `CASE` of [`money_sum`](Self::money_sum), in
    /// [`row_to_direction`](crate::row::row_to_direction) or in the SQLite step
    /// function could disagree with it, and every balance on that backend would
    /// come back inverted with nothing to say so.
    pub(crate) const DEBIT: i16 = 0;
    /// The credit code. See [`DEBIT`](Self::DEBIT).
    pub(crate) const CREDIT: i16 = 1;

    /// The stored code of one direction.
    pub(crate) fn direction_code(direction: Direction) -> i16 {
        match direction {
            Direction::Debit => Self::DEBIT,
            Direction::Credit => Self::CREDIT,
        }
    }

    /// The direction one stored code names, or `None` for a corrupt row. Takes
    /// an `i64`, because that is the width SQLite reads an integer at.
    pub(crate) fn direction_from_code(code: i64) -> Option<Direction> {
        match i16::try_from(code) {
            Ok(Self::DEBIT) => Some(Direction::Debit),
            Ok(Self::CREDIT) => Some(Direction::Credit),
            _ => None,
        }
    }

    /// An exact *directed* sum over a magnitude column and the direction column
    /// beside it, as a `SELECT` list entry.
    ///
    /// The pair is a non-negative magnitude and the side it points, and the
    /// result is directed, because netting a debit against a credit is what the
    /// aggregate is for. So this is the one expression in SQL that still
    /// produces a signed value, and `internals::from_signed` is its only
    /// reader.
    ///
    /// Both sides are exact and neither wraps. `NUMERIC` is arbitrary
    /// precision, and `kuatia_i128_directed_sum` accumulates with
    /// `i128::checked_add` and `checked_sub` and raises instead of an overflow.
    /// `COALESCE` and the zero-for-no-rows of the aggregate make an empty group
    /// a real row, so a caller never has to special-case `NULL`.
    pub(crate) fn money_sum(self, magnitude: &str, direction: &str) -> String {
        match self {
            Self::Postgres => format!(
                "CAST(COALESCE(SUM(CASE WHEN {direction} = {} THEN -{magnitude} ELSE {magnitude} END), 0) AS TEXT)",
                Self::DEBIT
            ),
            Self::Sqlite => format!("kuatia_i128_directed_sum({magnitude}, {direction})"),
        }
    }

    /// The `SELECT` list [`row_to_posting`](crate::row::row_to_posting) reads.
    /// Spelled out rather than `*` because the magnitude column needs
    /// [`money_read`](Self::money_read); the seven columns are shared by
    /// `postings` and `live_postings`. It covers the asset definition joined
    /// from the registry, because a posting carries an amount and an amount
    /// carries its asset. `direction` needs no cast and no alias: the only
    /// joined table is the registry, which has no column of that name. Pair it
    /// with [`joined`](crate::posting::joined).
    pub(crate) fn posting_columns(self) -> String {
        format!(
            "transfer_id, idx, owner, subaccount, asset, assets.data AS asset_def, {}, direction",
            self.money_read("magnitude")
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The code and the direction it names must agree in both directions. Every
    /// other copy of this mapping is in SQL or behind an FFI boundary, where
    /// nothing checks it.
    #[test]
    fn a_direction_round_trips_through_its_stored_code() {
        for direction in [Direction::Debit, Direction::Credit] {
            assert_eq!(
                Dialect::direction_from_code(i64::from(Dialect::direction_code(direction))),
                Some(direction)
            );
        }
        assert_eq!(Dialect::direction_code(Direction::Debit), 0);
        assert_eq!(Dialect::direction_from_code(2), None);
        assert_eq!(Dialect::direction_from_code(-1), None);
        assert_eq!(Dialect::direction_from_code(i64::from(i16::MAX) + 1), None);
    }

    /// The PostgreSQL arm negates the debit side, and nothing but the Postgres
    /// suite runs it. So the code it compares against comes from the constant.
    #[test]
    fn the_postgres_sum_negates_the_debit_code() {
        assert_eq!(
            Dialect::Postgres.money_sum("magnitude", "direction"),
            "CAST(COALESCE(SUM(CASE WHEN direction = 0 THEN -magnitude ELSE magnitude END), 0) AS TEXT)"
        );
        assert_eq!(
            Dialect::Sqlite.money_sum("magnitude", "direction"),
            "kuatia_i128_directed_sum(magnitude, direction)"
        );
    }
}
