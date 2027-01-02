use super::{USER, USER_SEARCH_COLUMNS, listing};
use crate::Timestamp;
use crate::backend::{Db, qualified};
use crate::ent::{MEMBERSHIP_COLUMNS, OrgMember, OrgMembership, Organization, User};
use anyhow::Result;
use sqlx::QueryBuilder;

pub const ORGANIZATION: &str = "organizations";
pub const USER_ORGANIZATION: &str = "user_organizations";

#[derive(Clone)]
pub struct OrganizationRepository {}

impl OrganizationRepository {
    pub fn new() -> Self {
        Self {}
    }
}

impl Default for OrganizationRepository {
    fn default() -> Self {
        Self::new()
    }
}

/// Select `projection` over the members of one organization, searched like the
/// users listing. The page and its total share this selection.
fn members(projection: &str, org_id: &str, query: Option<&str>) -> QueryBuilder<Db> {
    let mut sql = QueryBuilder::new("SELECT ");
    sql.push(projection)
        .push(" FROM ")
        .push(USER)
        .push(" e INNER JOIN ")
        .push(USER_ORGANIZATION)
        .push(" uo ON e.id = uo.user_id WHERE uo.org_id = ")
        .push_bind(org_id.to_owned());
    listing::text_filter(&mut sql, USER, USER_SEARCH_COLUMNS, query);
    sql
}

impl OrganizationRepository {
    /// Only active super-admins protect an organization's mutations. EXISTS
    /// avoids loading members and querying each one's privileges separately.
    pub async fn has_super_admin<'c, E>(&self, ex: E, org_id: &str) -> Result<bool>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM user_organizations uo
             INNER JOIN super_admins sa ON sa.user_id = uo.user_id
             WHERE uo.org_id = $1 AND sa.active = TRUE)",
        )
        .bind(org_id)
        .fetch_one(ex)
        .await?)
    }

    pub async fn create(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        name: &str,
        description: Option<&str>,
        attrs: Option<&serde_json::Value>,
    ) -> Result<Organization> {
        let org = Organization::new(name.to_string(), description.map(|d| d.to_string()));

        let row = sqlx::query_as::<_, Organization>(sqlx::AssertSqlSafe(format!(
            "
            INSERT INTO {tbl} (id, name, description, attrs, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING {columns}
        ",
            columns = Organization::COLUMNS,
            tbl = ORGANIZATION
        )))
        .bind(&org.id)
        .bind(&org.name)
        .bind(&org.description)
        // The column is NOT NULL; a request without attrs means "empty".
        .bind(attrs.unwrap_or(&org.attrs))
        .bind(org.created_at)
        .bind(org.updated_at)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn get_by_id<'c, E>(&self, ex: E, id: &str) -> Result<Option<Organization>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, Organization>(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM {tbl} WHERE id = $1",
            columns = Organization::COLUMNS,
            tbl = ORGANIZATION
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
    ) -> Result<Option<Organization>> {
        let row = sqlx::query_as::<_, Organization>(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM {tbl} WHERE id = $1 {for_update}",
            columns = Organization::COLUMNS,
            tbl = ORGANIZATION,
            for_update = crate::backend::FOR_UPDATE,
        )))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn count<'c, E>(&self, ex: E) -> Result<i64>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row: (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {tbl}",
            tbl = ORGANIZATION
        )))
        .fetch_one(ex)
        .await?;

        Ok(row.0)
    }

    pub async fn update(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        id: &str,
        name: &str,
        description: Option<&str>,
        attrs: Option<&serde_json::Value>,
    ) -> Result<Organization> {
        let updated_at = Timestamp::now();
        let row = sqlx::query_as::<_, Organization>(sqlx::AssertSqlSafe(format!(
            "
            UPDATE {tbl} SET name = $2, description = $3, attrs = $4, updated_at = $5 WHERE id = $1
            RETURNING {columns}
        ",
            columns = Organization::COLUMNS,
            tbl = ORGANIZATION
        )))
        .bind(id)
        .bind(name)
        .bind(description)
        .bind(attrs)
        .bind(updated_at)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn delete(&self, tx: &mut crate::backend::Tx<'_>, id: &str) -> Result<()> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {tbl} WHERE id = $1",
            tbl = ORGANIZATION
        )))
        .bind(id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    pub async fn add_user(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        user_id: &str,
        org_id: &str,
        role: &str,
    ) -> Result<()> {
        // Upsert: re-adding an existing member updates the role but keeps
        // the original membership created_at.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "
            INSERT INTO {tbl} (user_id, org_id, role, created_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (user_id, org_id) DO UPDATE SET role = EXCLUDED.role
        ",
            tbl = USER_ORGANIZATION
        )))
        .bind(user_id)
        .bind(org_id)
        .bind(role)
        .bind(Timestamp::now())
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    pub async fn remove_user(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        user_id: &str,
        org_id: &str,
    ) -> Result<()> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {tbl} WHERE user_id = $1 AND org_id = $2",
            tbl = USER_ORGANIZATION
        )))
        .bind(user_id)
        .bind(org_id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    pub async fn get_users<'c, E>(&self, ex: E, org_id: &str) -> Result<Vec<OrgMember>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let rows = sqlx::query_as::<_, OrgMember>(sqlx::AssertSqlSafe(format!(
            "
            SELECT {user}, {MEMBERSHIP_COLUMNS} FROM {users} u
            INNER JOIN {tbl} uo ON u.id = uo.user_id
            WHERE uo.org_id = $1
            ORDER BY u.created_at DESC, u.id DESC
        ",
            user = qualified("u", User::COLUMNS),
            users = USER,
            tbl = USER_ORGANIZATION
        )))
        .bind(org_id)
        .fetch_all(ex)
        .await?;

        Ok(rows)
    }

    pub async fn get_users_paginated<'c, E>(
        &self,
        ex: E,
        org_id: &str,
        query: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<OrgMember>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let projection = format!("{}, {MEMBERSHIP_COLUMNS}", qualified("e", User::COLUMNS));
        let mut sql = members(&projection, org_id, query);
        listing::finish(&mut sql, "id", limit);
        sql.push(" OFFSET ").push_bind(offset);

        Ok(sql.build_query_as::<OrgMember>().fetch_all(ex).await?)
    }

    pub async fn count_users<'c, E>(&self, ex: E, org_id: &str, query: Option<&str>) -> Result<i64>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let mut sql = members("COUNT(*)", org_id, query);

        Ok(sql.build_query_scalar().fetch_one(ex).await?)
    }

    pub async fn get_orgs_by_user<'c, E>(&self, ex: E, user_id: &str) -> Result<Vec<OrgMembership>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let rows = sqlx::query_as::<_, OrgMembership>(sqlx::AssertSqlSafe(format!(
            "
            SELECT {organization}, {MEMBERSHIP_COLUMNS} FROM {tbl_org} o
            INNER JOIN {tbl_uo} uo ON o.id = uo.org_id
            WHERE uo.user_id = $1
            ORDER BY o.created_at DESC, o.id DESC
        ",
            organization = qualified("o", Organization::COLUMNS),
            tbl_org = ORGANIZATION,
            tbl_uo = USER_ORGANIZATION
        )))
        .bind(user_id)
        .fetch_all(ex)
        .await?;

        Ok(rows)
    }

    pub async fn get_membership<'c, E>(
        &self,
        ex: E,
        user_id: &str,
        org_id: &str,
    ) -> Result<Option<OrgMembership>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, OrgMembership>(sqlx::AssertSqlSafe(format!(
            "
            SELECT {organization}, {MEMBERSHIP_COLUMNS} FROM {tbl_org} o
            INNER JOIN {tbl_uo} uo ON o.id = uo.org_id
            WHERE uo.user_id = $1 AND uo.org_id = $2
        ",
            organization = qualified("o", Organization::COLUMNS),
            tbl_org = ORGANIZATION,
            tbl_uo = USER_ORGANIZATION
        )))
        .bind(user_id)
        .bind(org_id)
        .fetch_optional(ex)
        .await?;

        Ok(row)
    }

    pub async fn get_membership_for_update(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        user_id: &str,
        org_id: &str,
    ) -> Result<Option<OrgMembership>> {
        let row = sqlx::query_as::<_, OrgMembership>(sqlx::AssertSqlSafe(format!(
            "
            SELECT {organization}, {MEMBERSHIP_COLUMNS} FROM {tbl_org} o
            INNER JOIN {tbl_uo} uo ON o.id = uo.org_id
            WHERE uo.user_id = $1 AND uo.org_id = $2
            {for_update}
        ",
            organization = qualified("o", Organization::COLUMNS),
            tbl_org = ORGANIZATION,
            tbl_uo = USER_ORGANIZATION,
            for_update = crate::backend::FOR_UPDATE,
        )))
        .bind(user_id)
        .bind(org_id)
        .fetch_optional(&mut **tx)
        .await?;

        Ok(row)
    }
}

impl OrganizationRepository {
    pub async fn page<'c, E>(
        &self,
        ex: E,
        page: &crate::ent::SearchPage<'_>,
    ) -> Result<Vec<Organization>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let mut sql = listing::search(
            ORGANIZATION,
            "id",
            Organization::COLUMNS,
            &["name", "description"],
            page,
        );
        listing::finish(&mut sql, "id", page.limit);
        Ok(sql.build_query_as::<Organization>().fetch_all(ex).await?)
    }
}
