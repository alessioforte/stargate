use crate::Timestamp;
use crate::ent::ServiceAccount;
use anyhow::Result;

pub const SERVICE_ACCOUNT: &str = "service_accounts";

#[derive(Clone)]
pub struct ServiceAccountRepository {}

impl ServiceAccountRepository {
    pub fn new() -> Self {
        Self {}
    }
}

impl Default for ServiceAccountRepository {
    fn default() -> Self {
        Self::new()
    }
}

impl ServiceAccountRepository {
    pub async fn create(
        &self,
        tx: &mut crate::backend::Tx<'_>,
        name: &str,
        description: Option<&str>,
        org_id: Option<&str>,
        attrs: Option<&serde_json::Value>,
    ) -> Result<ServiceAccount> {
        let sa = ServiceAccount::new(
            name.to_string(),
            description.map(|d| d.to_string()),
            org_id.map(|o| o.to_string()),
        );

        let row = sqlx::query_as::<_, ServiceAccount>(sqlx::AssertSqlSafe(format!(
            "
            INSERT INTO {tbl} (id, name, description, attrs, org_id, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING {columns}
        ",
            columns = ServiceAccount::COLUMNS,
            tbl = SERVICE_ACCOUNT
        )))
        .bind(&sa.id)
        .bind(&sa.name)
        .bind(&sa.description)
        // The column is NOT NULL; a request without attrs means "empty".
        .bind(attrs.unwrap_or(&sa.attrs))
        .bind(&sa.org_id)
        .bind(sa.created_at)
        .bind(sa.updated_at)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn get_by_id<'c, E>(&self, ex: E, id: &str) -> Result<Option<ServiceAccount>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let row = sqlx::query_as::<_, ServiceAccount>(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM {tbl} WHERE id = $1",
            columns = ServiceAccount::COLUMNS,
            tbl = SERVICE_ACCOUNT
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
    ) -> Result<Option<ServiceAccount>> {
        let row = sqlx::query_as::<_, ServiceAccount>(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM {tbl} WHERE id = $1 {for_update}",
            columns = ServiceAccount::COLUMNS,
            tbl = SERVICE_ACCOUNT,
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
            tbl = SERVICE_ACCOUNT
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
        org_id: Option<&str>,
        attrs: &serde_json::Value,
    ) -> Result<ServiceAccount> {
        let updated_at = Timestamp::now();
        let row = sqlx::query_as::<_, ServiceAccount>(sqlx::AssertSqlSafe(format!(
            "
            UPDATE {tbl} SET name = $2, description = $3, org_id = $4, attrs = $5, updated_at = $6 WHERE id = $1
            RETURNING {columns}
        ",
            columns = ServiceAccount::COLUMNS,
            tbl = SERVICE_ACCOUNT
        )))
        .bind(id)
        .bind(name)
        .bind(description)
        .bind(org_id)
        .bind(attrs)
        .bind(updated_at)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row)
    }

    pub async fn delete(&self, tx: &mut crate::backend::Tx<'_>, id: &str) -> Result<()> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {tbl} WHERE id = $1",
            tbl = SERVICE_ACCOUNT
        )))
        .bind(id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }
}

impl ServiceAccountRepository {
    pub async fn page<'c, E>(
        &self,
        ex: E,
        page: &crate::ent::SearchPage<'_>,
    ) -> Result<Vec<ServiceAccount>>
    where
        E: crate::backend::ReadExecutor<'c>,
    {
        let mut sql = super::listing::search(
            SERVICE_ACCOUNT,
            "id",
            ServiceAccount::COLUMNS,
            &["name", "description"],
            page,
        );
        super::listing::finish(&mut sql, "id", page.limit);
        Ok(sql.build_query_as::<ServiceAccount>().fetch_all(ex).await?)
    }
}
