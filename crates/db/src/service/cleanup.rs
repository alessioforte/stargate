//! SQL ownership spans execution: no lease can expire while an old worker
//! is still revoking. Dropping the claim rolls back and releases the lock.
use crate::backend::{FOR_UPDATE, FOR_UPDATE_SKIP_LOCKED, Tx};
use crate::ent::{StoreCleanupAction, StoreCleanupBacklog, StoreCleanupRow};
use anyhow::Result;
use jiff::SignedDuration;

use crate::Timestamp;

pub struct StoreCleanupClaim {
    tx: Tx<'static>,
    pub row: StoreCleanupRow,
}

impl StoreCleanupClaim {
    /// Whether the user row still exists. The check runs on the claim's
    /// transaction so executing a cleanup never needs a second pool
    /// connection while the row lock is held.
    pub async fn user_exists(&mut self, user_id: &str) -> Result<bool> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE id = $1")
                .bind(user_id)
                .fetch_optional(&mut *self.tx)
                .await?
                .is_some(),
        )
    }

    pub async fn finish(mut self, succeeded: bool) -> Result<()> {
        let now = Timestamp::now();
        let delay = 2_i64.pow(self.row.attempts.min(9) as u32).min(300);
        sqlx::query(
            "UPDATE store_cleanup SET attempts = attempts + 1,
            next_attempt_at = $2, completed_at = $3 WHERE id = $1",
        )
        .bind(&self.row.id)
        .bind(now + SignedDuration::from_secs(delay))
        .bind(succeeded.then_some(now))
        .execute(&mut *self.tx)
        .await?;
        self.tx.commit().await?;
        Ok(())
    }
}

pub(super) async fn enqueue(
    tx: &mut Tx<'_>,
    kind: &str,
    id: &str,
    action: StoreCleanupAction,
) -> Result<()> {
    let now = Timestamp::now();
    sqlx::query("INSERT INTO store_cleanup (id, resource_kind, resource_id, payload, created_at, next_attempt_at)
        VALUES ($1, $2, $3, $4, $5, $5)")
        .bind(ulid::Ulid::generate().to_string()).bind(kind).bind(id)
        .bind(serde_json::to_string(&action)?).bind(now).execute(&mut **tx).await?;
    Ok(())
}

impl super::Service {
    pub async fn pending_store_cleanup(
        &self,
        before: Option<&str>,
        limit: i64,
    ) -> Result<Vec<StoreCleanupRow>> {
        anyhow::ensure!(
            (1..=100).contains(&limit),
            "cleanup page size must be 1..100"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM store_cleanup WHERE completed_at IS NULL
            AND ($1 IS NULL OR id > $1) ORDER BY id LIMIT $2",
            columns = StoreCleanupRow::COLUMNS,
        )))
        .bind(before)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn store_cleanup_ids(&self, kind: &str, id: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM store_cleanup WHERE completed_at IS NULL
            AND resource_kind = $1 AND resource_id = $2 ORDER BY id",
        )
        .bind(kind)
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// An explicit id bypasses backoff and waits for an existing owner to
    /// finish. Only background claims skip rows owned by another worker.
    pub async fn claim_store_cleanup(&self, id: Option<&str>) -> Result<Option<StoreCleanupClaim>> {
        #[cfg(feature = "sqlite")]
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        #[cfg(feature = "postgres")]
        let mut tx = self.pool.begin().await?;
        #[cfg(feature = "postgres")]
        if id.is_some() {
            sqlx::query("SET LOCAL lock_timeout = '5s'")
                .execute(&mut *tx)
                .await?;
        }
        let lock = if id.is_some() {
            FOR_UPDATE
        } else {
            FOR_UPDATE_SKIP_LOCKED
        };
        let query = format!(
            "SELECT {columns} FROM store_cleanup WHERE completed_at IS NULL
            AND (($1 IS NOT NULL AND id = $1) OR ($1 IS NULL AND next_attempt_at <= $2))
            ORDER BY next_attempt_at, id LIMIT 1 {lock}",
            columns = StoreCleanupRow::COLUMNS,
        );
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(Timestamp::now())
            .fetch_optional(&mut *tx)
            .await?;
        match row {
            Some(row) => Ok(Some(StoreCleanupClaim { tx, row })),
            None => {
                tx.rollback().await?;
                Ok(None)
            }
        }
    }

    pub async fn store_cleanup_backlog(&self) -> Result<StoreCleanupBacklog> {
        Ok(sqlx::query_as(
            "SELECT COUNT(*) AS pending, MIN(created_at) AS oldest_pending
            FROM store_cleanup WHERE completed_at IS NULL",
        )
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn prune_store_cleanup(&self, before: Timestamp) -> Result<u64> {
        let query = format!(
            "DELETE FROM store_cleanup WHERE id IN (SELECT id FROM store_cleanup
            WHERE completed_at < $1 ORDER BY completed_at LIMIT 1000 {FOR_UPDATE_SKIP_LOCKED})"
        );
        Ok(sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(before)
            .execute(&self.pool)
            .await?
            .rows_affected())
    }
}

#[cfg(test)]
mod tests;
