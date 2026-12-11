//! SQL timestamps: UTC instants written as fixed-width text on SQLite.

use std::fmt;
use std::ops::{Add, Deref, Sub};
use std::str::FromStr;

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};

/// A UTC instant read from or written to SQL.
///
/// PostgreSQL stores it as `TIMESTAMPTZ`. SQLite stores it as `TEXT` and
/// compares those values lexicographically, so [`Timestamp`] always writes
/// exactly three fractional digits, the width of the column defaults
/// (`strftime('%Y-%m-%dT%H:%M:%fZ', 'now')`). A variable number of digits would
/// order incorrectly: `…:00.1Z` sorts after `…:00.12Z` even though it is
/// earlier.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct Timestamp(jiff::Timestamp);

impl Timestamp {
    pub fn now() -> Self {
        Self(jiff::Timestamp::now())
    }

    pub fn from_second(second: i64) -> Result<Self, jiff::Error> {
        jiff::Timestamp::from_second(second).map(Self)
    }

    pub fn to_jiff(self) -> jiff::Timestamp {
        self.0
    }
}

impl Deref for Timestamp {
    type Target = jiff::Timestamp;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Add<SignedDuration> for Timestamp {
    type Output = Self;

    fn add(self, rhs: SignedDuration) -> Self {
        Self(self.0 + rhs)
    }
}

impl Sub<SignedDuration> for Timestamp {
    type Output = Self;

    fn sub(self, rhs: SignedDuration) -> Self {
        Self(self.0 - rhs)
    }
}

impl Sub for Timestamp {
    type Output = SignedDuration;

    fn sub(self, rhs: Self) -> SignedDuration {
        self.0 - rhs.0
    }
}

impl FromStr for Timestamp {
    type Err = jiff::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse::<jiff::Timestamp>().map(Self)
    }
}

impl From<jiff::Timestamp> for Timestamp {
    fn from(value: jiff::Timestamp) -> Self {
        Self(value)
    }
}

impl From<Timestamp> for jiff::Timestamp {
    fn from(value: Timestamp) -> Self {
        value.0
    }
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use sqlx::sqlite::{Sqlite, SqliteArgumentsBuffer, SqliteTypeInfo, SqliteValueRef};
    use sqlx::{
        decode::Decode,
        encode::{Encode, IsNull},
        error::BoxDynError,
        types::Type,
    };

    use super::Timestamp;

    impl Type<Sqlite> for Timestamp {
        fn type_info() -> SqliteTypeInfo {
            <str as Type<Sqlite>>::type_info()
        }

        fn compatible(ty: &SqliteTypeInfo) -> bool {
            <str as Type<Sqlite>>::compatible(ty)
        }
    }

    impl Encode<'_, Sqlite> for Timestamp {
        fn encode_by_ref(&self, buf: &mut SqliteArgumentsBuffer) -> Result<IsNull, BoxDynError> {
            Encode::<Sqlite>::encode(format!("{:.3}", self.0), buf)
        }
    }

    impl<'r> Decode<'r, Sqlite> for Timestamp {
        fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
            let text = <&str as Decode<Sqlite>>::decode(value)?;
            Ok(text.parse::<jiff::Timestamp>()?.into())
        }
    }
}

#[cfg(feature = "postgres")]
mod postgres {
    use jiff_sqlx::Timestamp as SqlxTimestamp;
    use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef, Postgres};
    use sqlx::{
        decode::Decode,
        encode::{Encode, IsNull},
        error::BoxDynError,
        types::Type,
    };

    use super::Timestamp;

    impl Type<Postgres> for Timestamp {
        fn type_info() -> PgTypeInfo {
            <SqlxTimestamp as Type<Postgres>>::type_info()
        }
    }

    impl Encode<'_, Postgres> for Timestamp {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            <SqlxTimestamp as Encode<Postgres>>::encode_by_ref(&self.0.into(), buf)
        }
    }

    impl<'r> Decode<'r, Postgres> for Timestamp {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            <SqlxTimestamp as Decode<Postgres>>::decode(value).map(|value| value.to_jiff().into())
        }
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::Timestamp;

    #[tokio::test]
    async fn existing_text_timestamps_read_back_and_new_ones_order_by_time() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE events (
                id INTEGER PRIMARY KEY,
                at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        // Rows written before this change: chrono's `+00:00` offsets and the
        // column default's `Z` with milliseconds.
        sqlx::query(
            "INSERT INTO events (id, at) VALUES
                (1, '2026-12-06T09:00:23.769601+00:00'),
                (2, '2026-12-06T09:00:23.769Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let early: Timestamp = "2026-12-06T09:00:23.1Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .into();
        let middle: Timestamp = "2026-12-06T09:00:23.12Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .into();
        for (id, value) in [(3, early), (4, middle)] {
            sqlx::query("INSERT INTO events (id, at) VALUES ($1, $2)")
                .bind(id)
                .bind(value)
                .execute(&pool)
                .await
                .unwrap();
        }

        let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, at FROM events ORDER BY at")
            .fetch_all(&pool)
            .await
            .unwrap();
        // The legacy rows 1 and 2 fall in the same millisecond but keep their
        // relative text order; only the new values are guaranteed to order by
        // time against the others.
        assert_eq!(
            rows.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![3, 4, 1, 2]
        );
        assert_eq!(rows[0].1, "2026-12-06T09:00:23.100Z");
        assert_eq!(rows[1].1, "2026-12-06T09:00:23.120Z");

        let legacy: (Timestamp, Timestamp) =
            sqlx::query_as("SELECT at, at FROM events WHERE id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(legacy.0, legacy.1);
        assert_eq!(legacy.0.to_string(), "2026-12-06T09:00:23.769601Z");
    }
}
