use crate::ent::{
    MAX_EMAIL_LEN, MAX_NICKNAME_LEN, User, canonical_email, canonical_nickname,
    display_name_is_valid, email_fits_column, nickname_is_valid,
};
use anyhow::{Result, ensure};
use chrono::Utc;

pub const USER: &str = "users";

#[derive(Clone)]
pub struct UserRepository {}

impl UserRepository {
    pub fn new() -> Self {
        Self {}
    }
}

impl Default for UserRepository {
    fn default() -> Self {
        Self::new()
    }
}

impl UserRepository {
    pub async fn create(&self, tx: &mut crate::backend::Tx<'_>, user: User) -> Result<User> {
        ensure_email_fits_column(&user)?;
        ensure_nickname_is_valid(&user)?;
        ensure_display_names_are_valid(&user)?;
        let row = sqlx::query_as::<_, User>(
            sqlx::AssertSqlSafe(format!(
                "
            INSERT INTO {users} (id, email, given_name, family_name, nickname, picture, phone_number, attrs, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            RETURNING *
        ",
                users = USER
            )),
        )
        .bind(&user.id)
        .bind(canonical_email(&user.email))
        .bind(&user.given_name)
        .bind(&user.family_name)
        .bind(canonical_nickname(&user.nickname))
        .bind(&user.picture)
        .bind(&user.phone_number)
        .bind(&user.attrs)
        .bind(user.created_at)
        .bind(user.updated_at)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn search<'c, E>(&self, ex: E, query: &str) -> Result<Vec<User>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let rows = sqlx::query_as::<_, User>(
            sqlx::AssertSqlSafe(format!(
                "
            SELECT * FROM {users}
            WHERE email {like} $1 {esc} OR given_name {like} $1 {esc} OR family_name {like} $1 {esc} OR nickname {like} $1 {esc}
            ORDER BY created_at DESC, id DESC
        ",
                users = USER,
                like = crate::backend::LIKE,
                esc = crate::backend::LIKE_ESCAPE
            )),
        )
        .bind(crate::backend::like_contains(query))
        .fetch_all(ex)
        .await?;

        Ok(rows)
    }

    pub async fn get_by_nickname<'c, E>(&self, ex: E, nickname: &str) -> Result<Option<User>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, User>(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM {users} WHERE nickname = $1",
            users = USER
        )))
        .bind(canonical_nickname(nickname))
        .fetch_optional(ex)
        .await?;

        Ok(row)
    }

    /// Email-only lookup for flows keyed by an address.
    pub async fn get_by_email<'c, E>(&self, ex: E, email: &str) -> Result<Option<User>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, User>(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM {users} WHERE email = $1",
            users = USER
        )))
        .bind(canonical_email(email))
        .fetch_optional(ex)
        .await?;

        Ok(row)
    }

    pub async fn update(&self, tx: &mut crate::backend::Tx<'_>, user: User) -> Result<User> {
        ensure_email_fits_column(&user)?;
        ensure_nickname_is_valid(&user)?;
        ensure_display_names_are_valid(&user)?;
        let updated_at = Utc::now();
        let row = sqlx::query_as::<_, User>(
            sqlx::AssertSqlSafe(format!(
                "
            UPDATE {users}
            SET email = $2, given_name = $3, family_name = $4, nickname = $5, picture = $6, phone_number = $7, attrs = $8, updated_at = $9
            WHERE id = $1
            RETURNING *
        ",
                users = USER
            )),
        )
        .bind(&user.id)
        .bind(canonical_email(&user.email))
        .bind(&user.given_name)
        .bind(&user.family_name)
        .bind(canonical_nickname(&user.nickname))
        .bind(&user.picture)
        .bind(&user.phone_number)
        .bind(&user.attrs)
        .bind(updated_at)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn update_attrs(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        id: &str,
        attrs: &serde_json::Value,
    ) -> Result<User> {
        Ok(sqlx::query_as::<_, User>(sqlx::AssertSqlSafe(format!(
            "UPDATE {users} SET attrs = $2, updated_at = $3 WHERE id = $1 RETURNING *",
            users = USER,
        )))
        .bind(id)
        .bind(attrs)
        .bind(Utc::now())
        .fetch_one(&mut **tx)
        .await?)
    }

    pub async fn get_all<'c, E>(&self, ex: E, limit: i64, offset: i64) -> Result<Vec<User>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let rows = sqlx::query_as::<_, User>(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM {users} ORDER BY created_at DESC, id DESC LIMIT $1 OFFSET $2",
            users = USER
        )))
        .bind(limit)
        .bind(offset)
        .fetch_all(ex)
        .await?;

        Ok(rows)
    }

    /// Users in descending id order, strictly before `before`, optionally only
    /// the members of `org_id`. A keyset page costs the same at any depth.
    pub async fn page_by_id<'c, E>(
        &self,
        ex: E,
        org_id: Option<&str>,
        before: Option<&str>,
        limit: i64,
    ) -> Result<Vec<User>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let sql = Self::page_by_id_sql(org_id.is_some(), before.is_some());
        let mut query = sqlx::query_as::<_, User>(sqlx::AssertSqlSafe(sql));
        if let Some(org_id) = org_id {
            query = query.bind(org_id);
        }
        if let Some(before) = before {
            query = query.bind(before);
        }
        Ok(query.bind(limit).fetch_all(ex).await?)
    }

    /// The query of `page_by_id`, binding the organization, the cursor and the
    /// limit in that order, each only when present.
    pub(crate) fn page_by_id_sql(by_org: bool, before: bool) -> String {
        let mut parameters = 0;
        let mut parameter = || {
            parameters += 1;
            format!("${parameters}")
        };
        let mut conditions = Vec::new();
        // Members are keyed by `uo.user_id`, equal to `u.id`, so the
        // `(org_id, user_id)` index yields them in page order.
        let (join, key) = if by_org {
            conditions.push(format!("uo.org_id = {}", parameter()));
            let join = format!(
                "INNER JOIN {members} uo ON uo.user_id = u.id",
                members = super::USER_ORGANIZATION
            );
            (join, "uo.user_id")
        } else {
            (String::new(), "u.id")
        };
        if before {
            conditions.push(format!("{key} < {}", parameter()));
        }
        let filter = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        format!(
            "SELECT u.* FROM {users} u {join} {filter} ORDER BY {key} DESC LIMIT {limit}",
            users = USER,
            limit = parameter()
        )
    }

    pub async fn count<'c, E>(&self, ex: E) -> Result<i64>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row: (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {users}",
            users = USER
        )))
        .fetch_one(ex)
        .await?;

        Ok(row.0)
    }

    pub async fn search_with_pagination<'c, E>(
        &self,
        ex: E,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<User>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let pattern = crate::backend::like_contains(query);
        let rows = sqlx::query_as::<_, User>(
            sqlx::AssertSqlSafe(format!(
                "SELECT * FROM {users}
                 WHERE email {like} $1 {esc} OR given_name {like} $1 {esc} OR family_name {like} $1 {esc} OR nickname {like} $1 {esc}
                 ORDER BY created_at DESC, id DESC LIMIT $2 OFFSET $3",
                users = USER,
                like = crate::backend::LIKE,
                esc = crate::backend::LIKE_ESCAPE
            )),
        )
        .bind(&pattern)
        .bind(limit)
        .bind(offset)
        .fetch_all(ex)
        .await?;

        Ok(rows)
    }

    pub async fn count_search<'c, E>(&self, ex: E, query: &str) -> Result<i64>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let pattern = crate::backend::like_contains(query);
        let row: (i64,) = sqlx::query_as(
            sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {users}
                 WHERE email {like} $1 {esc} OR given_name {like} $1 {esc} OR family_name {like} $1 {esc} OR nickname {like} $1 {esc}",
                users = USER,
                like = crate::backend::LIKE,
                esc = crate::backend::LIKE_ESCAPE
            )),
        )
        .bind(&pattern)
        .fetch_one(ex)
        .await?;

        Ok(row.0)
    }

    pub async fn get_by_id<'c, E>(&self, ex: E, id: &str) -> Result<Option<User>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, User>(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM {users} WHERE id = $1",
            users = USER
        )))
        .bind(id)
        .fetch_optional(ex)
        .await?;

        Ok(row)
    }

    pub async fn get_by_id_for_update(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        id: &str,
    ) -> Result<Option<User>> {
        let row = sqlx::query_as::<_, User>(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM {users} WHERE id = $1 {for_update}",
            users = USER,
            for_update = crate::backend::FOR_UPDATE,
        )))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn delete(&self, tx: &mut crate::backend::Tx<'_>, id: &str) -> Result<()> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {users} WHERE id = $1",
            users = USER
        )))
        .bind(id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }
}

/// Every write path goes through the repository, so these are the invariants'
/// last line: callers validate first to answer with a precise error.
fn ensure_email_fits_column(user: &User) -> Result<()> {
    ensure!(
        email_fits_column(&user.email),
        "email must not exceed {MAX_EMAIL_LEN} octets"
    );
    Ok(())
}

fn ensure_nickname_is_valid(user: &User) -> Result<()> {
    ensure!(
        nickname_is_valid(&user.nickname, &user.email),
        "nickname must not be empty or exceed {MAX_NICKNAME_LEN} octets, and may contain '@' only as the account's own email"
    );
    Ok(())
}

fn ensure_display_names_are_valid(user: &User) -> Result<()> {
    ensure!(
        user.given_name.as_deref().is_none_or(display_name_is_valid)
            && user
                .family_name
                .as_deref()
                .is_none_or(display_name_is_valid),
        "given and family names must not contain control characters, line separators, or invisible formatting characters"
    );
    Ok(())
}
