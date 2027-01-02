use crate::backend::{Db, qualified};
use crate::ent::{ApiKeyFilter, ApiKeyOwner, SearchPage, UserFilter};
use sqlx::QueryBuilder;

pub(super) fn search(
    table: &'static str,
    key: &'static str,
    columns: &str,
    searched: &[&'static str],
    page: &SearchPage<'_>,
) -> QueryBuilder<Db> {
    let mut sql = QueryBuilder::new("SELECT ");
    sql.push(qualified("e", columns))
        .push(" FROM ")
        .push(table)
        .push(" e WHERE TRUE");
    text_filter(&mut sql, table, searched, page.query);
    if let Some(before) = page.before {
        sql.push(" AND (e.created_at, e.")
            .push(key)
            .push(") < (")
            .push_bind(before.created_at)
            .push(", ")
            .push_bind(before.id.clone())
            .push(")");
    }
    sql
}

/// Keep the rows of `table` (aliased `e`) with a column containing `query`.
/// A missing or whitespace-only query keeps every row.
pub(super) fn text_filter(
    sql: &mut QueryBuilder<Db>,
    // Only SQLite names the table, to reach its FTS index.
    #[cfg_attr(feature = "postgres", allow(unused_variables))] table: &'static str,
    columns: &[&'static str],
    query: Option<&str>,
) {
    let Some(query) = query.filter(|query| !query.trim().is_empty()) else {
        return;
    };
    // FTS narrows candidates; LIKE remains authoritative, including its
    // literal wildcard escaping and backend-specific case semantics.
    #[cfg(feature = "sqlite")]
    if query.chars().count() >= 3 {
        sql.push(" AND e.rowid IN (SELECT rowid FROM ")
            .push(table)
            .push("_search WHERE ")
            .push(table)
            .push("_search MATCH ")
            .push_bind(format!("\"{}\"", query.replace('"', "\"\"")))
            .push(")");
    }
    sql.push(" AND (");
    for (index, column) in columns.iter().enumerate() {
        if index != 0 {
            sql.push(" OR ");
        }
        sql.push("e.")
            .push(*column)
            .push(" ")
            .push(crate::backend::LIKE)
            .push(" ")
            .push_bind(crate::backend::like_contains(query))
            .push(" ")
            .push(crate::backend::LIKE_ESCAPE);
    }
    sql.push(")");
}

pub(super) fn api_key_filter(sql: &mut QueryBuilder<Db>, filter: &ApiKeyFilter<'_>) {
    if filter.user_id.is_some() || matches!(filter.owner, Some(ApiKeyOwner::User)) {
        sql.push(" AND EXISTS (SELECT 1 FROM user_api_keys owner WHERE owner.api_key_id = e.id");
        if let Some(id) = filter.user_id {
            sql.push(" AND owner.user_id = ").push_bind(id.to_owned());
        }
        sql.push(")");
    }
    if filter.service_account_id.is_some()
        || matches!(filter.owner, Some(ApiKeyOwner::ServiceAccount))
    {
        sql.push(" AND EXISTS (SELECT 1 FROM service_account_api_keys owner WHERE owner.api_key_id = e.id");
        if let Some(id) = filter.service_account_id {
            sql.push(" AND owner.service_account_id = ")
                .push_bind(id.to_owned());
        }
        sql.push(")");
    }
}

pub(super) fn user_filter(sql: &mut QueryBuilder<Db>, filter: &UserFilter<'_>) {
    if let Some(organization_id) = filter.organization_id {
        // The (org_id, user_id) index makes the subquery an index scan over one
        // organization's memberships; the users table is never joined through a
        // full scan of the membership table.
        sql.push(" AND e.id IN (SELECT user_id FROM ")
            .push(super::USER_ORGANIZATION)
            .push(" WHERE org_id = ")
            .push_bind(organization_id.to_owned())
            .push(")");
    }
}

pub(super) fn finish(sql: &mut QueryBuilder<Db>, key: &'static str, limit: i64) {
    sql.push(" ORDER BY e.created_at DESC, e.")
        .push(key)
        .push(" DESC LIMIT ")
        .push_bind(limit);
}
