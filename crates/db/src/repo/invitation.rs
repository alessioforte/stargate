use crate::Timestamp;
use crate::ent::{InvitationFilter, InvitationStatus, SearchPage, UserInvitation, canonical_email};
use anyhow::Result;
use sqlx::QueryBuilder;

pub const USER_INVITATION: &str = "user_invitations";

#[derive(Clone)]
pub struct UserInvitationRepository {}

impl UserInvitationRepository {
    pub fn new() -> Self {
        Self {}
    }

    pub async fn create(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        invitation: UserInvitation,
    ) -> Result<UserInvitation> {
        let row = sqlx::query_as::<_, UserInvitation>(sqlx::AssertSqlSafe(format!(
            "
            INSERT INTO {tbl} (
                id, email, token_hash, locale, given_name, family_name, nickname,
                picture, phone_number, attrs, organization_id, role, client_id,
                target_link_uri, invited_by_type, invited_by, created_at, sent_at,
                expires_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)
            RETURNING {columns}
        ",
            columns = UserInvitation::COLUMNS,
            tbl = USER_INVITATION
        )))
        .bind(&invitation.id)
        .bind(canonical_email(&invitation.email))
        .bind(&invitation.token_hash)
        .bind(&invitation.locale)
        .bind(&invitation.given_name)
        .bind(&invitation.family_name)
        .bind(&invitation.nickname)
        .bind(&invitation.picture)
        .bind(&invitation.phone_number)
        .bind(&invitation.attrs)
        .bind(&invitation.organization_id)
        .bind(&invitation.role)
        .bind(&invitation.client_id)
        .bind(&invitation.target_link_uri)
        .bind(&invitation.invited_by_type)
        .bind(&invitation.invited_by)
        .bind(invitation.created_at)
        .bind(invitation.sent_at)
        .bind(invitation.expires_at)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn get_by_id<'c, E>(&self, ex: E, id: &str) -> Result<Option<UserInvitation>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, UserInvitation>(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM {tbl} WHERE id = $1",
            columns = UserInvitation::COLUMNS,
            tbl = USER_INVITATION
        )))
        .bind(id)
        .fetch_optional(ex)
        .await?;

        Ok(row)
    }

    /// The row lock serializes a completion against a concurrent revoke or
    /// resend; SQLite has one writer per transaction and no `FOR UPDATE`.
    pub async fn get_by_id_for_update(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        id: &str,
    ) -> Result<Option<UserInvitation>> {
        let row = sqlx::query_as::<_, UserInvitation>(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM {tbl} WHERE id = $1 {for_update}",
            columns = UserInvitation::COLUMNS,
            tbl = USER_INVITATION,
            for_update = crate::backend::FOR_UPDATE
        )))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn get_by_token_hash<'c, E>(
        &self,
        ex: E,
        token_hash: &str,
    ) -> Result<Option<UserInvitation>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, UserInvitation>(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM {tbl} WHERE token_hash = $1",
            columns = UserInvitation::COLUMNS,
            tbl = USER_INVITATION
        )))
        .bind(token_hash)
        .fetch_optional(ex)
        .await?;

        Ok(row)
    }

    /// Replace an expired invitation for the same address instead of making
    /// the administrator revoke it first.
    pub async fn delete_expired_for_email(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        email: &str,
        now: Timestamp,
    ) -> Result<u64> {
        let result = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {tbl} WHERE email = $1 AND expires_at <= $2",
            tbl = USER_INVITATION
        )))
        .bind(canonical_email(email))
        .bind(now)
        .execute(&mut **tx)
        .await?;

        Ok(result.rows_affected())
    }

    /// Remove the row only while it is still pending, so two completions of
    /// the same invitation cannot both create a user.
    pub async fn delete_pending(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        id: &str,
        now: Timestamp,
    ) -> Result<u64> {
        let result = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {tbl} WHERE id = $1 AND expires_at > $2",
            tbl = USER_INVITATION
        )))
        .bind(id)
        .bind(now)
        .execute(&mut **tx)
        .await?;

        Ok(result.rows_affected())
    }

    pub async fn delete(&self, tx: &mut crate::backend::Tx<'_>, id: &str) -> Result<()> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {tbl} WHERE id = $1",
            tbl = USER_INVITATION
        )))
        .bind(id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    pub async fn delete_for_email(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        email: &str,
    ) -> Result<Option<UserInvitation>> {
        let row = sqlx::query_as::<_, UserInvitation>(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {tbl} WHERE email = $1 RETURNING {columns}",
            columns = UserInvitation::COLUMNS,
            tbl = USER_INVITATION
        )))
        .bind(canonical_email(email))
        .fetch_optional(&mut **tx)
        .await?;

        Ok(row)
    }

    /// Rotate the link token and renew both deadlines in one write.
    pub async fn resend(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        id: &str,
        token_hash: &str,
        sent_at: Timestamp,
        expires_at: Timestamp,
    ) -> Result<Option<UserInvitation>> {
        let row = sqlx::query_as::<_, UserInvitation>(sqlx::AssertSqlSafe(format!(
            "
            UPDATE {tbl}
            SET token_hash = $2, sent_at = $3, expires_at = $4
            WHERE id = $1
            RETURNING {columns}
        ",
            columns = UserInvitation::COLUMNS,
            tbl = USER_INVITATION
        )))
        .bind(id)
        .bind(token_hash)
        .bind(sent_at)
        .bind(expires_at)
        .fetch_optional(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn page<'c, E>(
        &self,
        ex: E,
        page: &SearchPage<'_>,
        filter: &InvitationFilter<'_>,
    ) -> Result<Vec<UserInvitation>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let now = Timestamp::now();
        let mut sql = QueryBuilder::new("SELECT ");
        sql.push(UserInvitation::COLUMNS)
            .push(" FROM ")
            .push(USER_INVITATION)
            .push(" WHERE TRUE");
        if let Some(query) = page.query.filter(|query| !query.trim().is_empty()) {
            sql.push(" AND email ")
                .push(crate::backend::LIKE)
                .push(" ")
                .push_bind(crate::backend::like_contains(&canonical_email(query)))
                .push(" ")
                .push(crate::backend::LIKE_ESCAPE);
        }
        if let Some(organization_id) = filter.organization_id {
            sql.push(" AND organization_id = ")
                .push_bind(organization_id.to_owned());
        }
        match filter.status {
            Some(InvitationStatus::Pending) => {
                sql.push(" AND expires_at > ").push_bind(now);
            }
            Some(InvitationStatus::Expired) => {
                sql.push(" AND expires_at <= ").push_bind(now);
            }
            None => {}
        }
        if let Some(before) = page.before {
            sql.push(" AND (created_at, id) < (")
                .push_bind(before.created_at)
                .push(", ")
                .push_bind(before.id.clone())
                .push(")");
        }
        sql.push(" ORDER BY created_at DESC, id DESC LIMIT ")
            .push_bind(page.limit);

        Ok(sql.build_query_as::<UserInvitation>().fetch_all(ex).await?)
    }
}

impl Default for UserInvitationRepository {
    fn default() -> Self {
        Self::new()
    }
}
