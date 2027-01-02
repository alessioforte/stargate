#[cfg(feature = "postgres")]
pub type Db = sqlx::Postgres;
#[cfg(feature = "sqlite")]
pub type Db = sqlx::Sqlite;

pub type Pool = sqlx::Pool<Db>;
pub type Tx<'a> = sqlx::Transaction<'a, Db>;

pub trait ReadExecutor<'c>: sqlx::Executor<'c, Database = Db> {}

impl<'c, T> ReadExecutor<'c> for T where T: sqlx::Executor<'c, Database = Db> {}

#[cfg(feature = "postgres")]
pub const LIKE: &str = "ILIKE";
#[cfg(feature = "sqlite")]
pub const LIKE: &str = "LIKE";

#[cfg(feature = "postgres")]
pub const FOR_UPDATE: &str = "FOR UPDATE";
#[cfg(feature = "sqlite")]
pub const FOR_UPDATE: &str = "";

#[cfg(feature = "postgres")]
pub const FOR_UPDATE_API_KEY: &str = "FOR UPDATE OF ak";
#[cfg(feature = "sqlite")]
pub const FOR_UPDATE_API_KEY: &str = "";

/// Row lock for a batch that concurrent workers split between them:
/// PostgreSQL skips rows another transaction holds; SQLite has one writer.
#[cfg(feature = "postgres")]
pub const FOR_UPDATE_SKIP_LOCKED: &str = "FOR UPDATE SKIP LOCKED";
#[cfg(feature = "sqlite")]
pub const FOR_UPDATE_SKIP_LOCKED: &str = "";

/// Cast for a text parameter compared with a fixed-length `CHAR` column.
/// PostgreSQL then compares `bpchar` values and can use the column's index
/// instead of casting every row to `text`; unlike `char(n)`, `bpchar` never
/// truncates a longer value into a match. SQLite stores these columns as text.
#[cfg(feature = "postgres")]
pub const CHAR_CAST: &str = "::bpchar";
#[cfg(feature = "sqlite")]
pub const CHAR_CAST: &str = "";

/// `ESCAPE` clause to append after every `LIKE`/`ILIKE $n` that binds a
/// pattern built with [`like_contains`], so user-supplied `%` and `_` are
/// matched literally rather than as wildcards.
pub const LIKE_ESCAPE: &str = "ESCAPE '\\'";

/// Build a `%…%` "contains" pattern for `LIKE`/`ILIKE`, escaping the wildcard
/// metacharacters (`\`, `%`, `_`) in `query` with a backslash. Must be used
/// with a clause that declares [`LIKE_ESCAPE`].
pub fn like_contains(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for ch in query.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

/// Prefix every column of a comma-separated list with a table alias, for
/// queries that join other tables.
pub fn qualified(alias: &str, columns: &str) -> String {
    columns
        .split(", ")
        .map(|column| format!("{alias}.{column}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::{like_contains, qualified};

    #[test]
    fn qualified_prefixes_every_column() {
        assert_eq!(qualified("e", "id"), "e.id");
        assert_eq!(
            qualified("e", "id, name, created_at"),
            "e.id, e.name, e.created_at"
        );
    }

    #[test]
    fn like_contains_escapes_wildcards() {
        assert_eq!(like_contains("abc"), "%abc%");
        assert_eq!(like_contains("50%"), "%50\\%%");
        assert_eq!(like_contains("a_b"), "%a\\_b%");
        assert_eq!(like_contains("a\\b"), "%a\\\\b%");
    }
}
