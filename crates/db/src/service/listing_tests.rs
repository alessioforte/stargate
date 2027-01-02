use super::*;
use crate::Timestamp;
use crate::ent::{ApiKeyFilter, ApiKeyOwner, ListCursor, SearchPage, UserFilter};

async fn database() -> Service {
    #[cfg(feature = "sqlite")]
    let service = init("sqlite::memory:").await.unwrap();
    #[cfg(feature = "postgres")]
    let service = init(&std::env::var("TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    service.migrate().await.unwrap();
    service
}

// Every collection uses its real repository projection, not a second copy of
// the search builder. The old LIKE predicate supplies the semantic oracle.
async fn ids(service: &Service, table: &str, page: &SearchPage<'_>) -> Vec<String> {
    match table {
        "users" => service
            .page_users(page, &UserFilter::default())
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect(),
        "organizations" => service
            .page_organizations(page)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect(),
        "service_accounts" => service
            .page_service_accounts(page)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect(),
        "oauth_clients" => service
            .page_oauth_clients(page)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.client_id)
            .collect(),
        "api_keys" => service
            .page_api_keys(page, &ApiKeyFilter::default())
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect(),
        _ => unreachable!(),
    }
}

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires disposable PostgreSQL")]
async fn indexed_search_preserves_literals_and_keyset_order_for_every_collection() {
    let service = database().await;
    let prefix = ulid::Ulid::generate().to_string().to_lowercase();
    let created: Timestamp = "2020-01-02T03:04:05Z".parse().unwrap();
    for (table, key, column, insert) in [
        (
            "users",
            "id",
            "given_name",
            "INSERT INTO users (id, email, nickname, given_name, created_at) VALUES ($1, $2, $1, $3, $4)",
        ),
        (
            "organizations",
            "id",
            "name",
            "INSERT INTO organizations (id, name, created_at) VALUES ($1, $3, $4)",
        ),
        (
            "service_accounts",
            "id",
            "description",
            "INSERT INTO service_accounts (id, name, description, created_at) VALUES ($1, $2, $3, $4)",
        ),
        (
            "oauth_clients",
            "client_id",
            "description",
            "INSERT INTO oauth_clients (client_id, name, description, token_endpoint_auth_method, created_at) VALUES ($1, $2, $3, 'none', $4)",
        ),
        (
            "api_keys",
            "id",
            "label",
            "INSERT INTO api_keys (id, key_hash, label, created_at) VALUES ($1, $2, $3, $4)",
        ),
    ] {
        // All statements bind the same four parameters. Keep unused $2 in
        // the organization statement typed on PostgreSQL as well.
        let insert = if table == "organizations" {
            "INSERT INTO organizations (id, name, description, created_at) VALUES ($1, $3, $2, $4)"
        } else {
            insert
        };
        for (index, value) in ["needle%_\\\"aΩx", "needle plain", "unrelated"]
            .iter()
            .enumerate()
        {
            sqlx::query(insert)
                .bind(format!("{prefix}-{index}"))
                .bind(format!("{prefix}-{index}@example.test"))
                .bind(format!("{prefix} {value}"))
                .bind(created)
                .execute(&service.pool)
                .await
                .unwrap();
        }
        for query in [
            "needle",
            "%_",
            "\\\"",
            "aΩx",
            "NEEDLE",
            "plain",
            "absent",
            "\"",
            "_",
            "%_\\\"",
            "needle\" AND",
        ] {
            let expected: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT {key} FROM {table} WHERE {column} {} $1 {} AND {key} LIKE $2 ORDER BY created_at DESC, {key} DESC",
                crate::backend::LIKE, crate::backend::LIKE_ESCAPE,
            )))
            .bind(crate::backend::like_contains(query)).bind(format!("{prefix}%"))
            .fetch_all(&service.pool).await.unwrap();
            let actual = ids(
                &service,
                table,
                &SearchPage {
                    query: Some(query),
                    limit: 10000,
                    ..Default::default()
                },
            )
            .await;
            let actual: Vec<_> = actual
                .into_iter()
                .filter(|id| id.starts_with(&prefix))
                .collect();
            assert_eq!(
                actual,
                expected.into_iter().map(|r| r.0).collect::<Vec<_>>(),
                "{table}: {query:?}"
            );
        }
        let page = SearchPage {
            query: Some(&format!("{prefix} needle")),
            limit: 1,
            ..Default::default()
        };
        let first = ids(&service, table, &page).await;
        // Restrict to this fixture with a cursor below its second row: all
        // fixtures share created_at, and each table has only these two hits.
        let first_id = first.iter().find(|id| id.starts_with(&prefix)).unwrap();
        assert_eq!(first_id, &format!("{prefix}-1"));
        let cursor = ListCursor {
            created_at: created,
            id: first_id.clone(),
        };
        // A newly inserted newer row cannot shift the next page; deletion of
        // the cursor row cannot invalidate the position either.
        sqlx::query(insert)
            .bind(format!("{prefix}-new"))
            .bind(format!("{prefix}-new@example.test"))
            .bind(format!("{prefix} needle newer"))
            .bind(created + jiff::SignedDuration::from_hours(24))
            .execute(&service.pool)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE {key} = $1"
        )))
        .bind(first_id)
        .execute(&service.pool)
        .await
        .unwrap();
        let next = ids(
            &service,
            table,
            &SearchPage {
                before: Some(&cursor),
                ..page
            },
        )
        .await;
        assert_eq!(next, [format!("{prefix}-0")]);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET {column} = 'changed marker' WHERE {key} = $1"
        )))
        .bind(format!("{prefix}-0"))
        .execute(&service.pool)
        .await
        .unwrap();
        let next = ids(
            &service,
            table,
            &SearchPage {
                query: Some("needle"),
                before: Some(&cursor),
                limit: 1,
            },
        )
        .await;
        assert!(next.is_empty());
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE {key} LIKE $1"
        )))
        .bind(format!("{prefix}%"))
        .execute(&service.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires disposable PostgreSQL")]
async fn service_account_attrs_writes_keep_search_index_current() {
    let service = database().await;
    let prefix = ulid::Ulid::generate().to_string().to_lowercase();
    let ctx = TrustedAuditContext::admin_control_plane(
        crate::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
        crate::ent::TrustedAuditRequest::from_http(
            ulid::Ulid::generate().to_string(),
            None,
            None,
            None,
        ),
    );
    let account = service
        .create_service_account(
            &format!("{prefix} name needle"),
            Some(&format!("{prefix} description")),
            None,
            Some(&serde_json::json!({ "quota": "plan" })),
            ctx.clone(),
        )
        .await
        .unwrap();
    let find = |query: &str| {
        let service = &service;
        let query = query.to_string();
        let id = account.id.clone();
        async move {
            service
                .page_service_accounts(&SearchPage {
                    query: Some(&query),
                    limit: 100,
                    ..Default::default()
                })
                .await
                .unwrap()
                .into_iter()
                .filter(|row| row.id == id)
                .count()
        }
    };
    assert_eq!(find(&format!("{prefix} name needle")).await, 1);

    let updated = service
        .update_service_account(
            &account.id,
            &format!("{prefix} renamed marker"),
            Some(&format!("{prefix} description")),
            Some(&serde_json::json!({ "quota": "other" })),
            ctx,
        )
        .await
        .unwrap();
    assert_eq!(updated.attrs, serde_json::json!({ "quota": "other" }));
    assert_eq!(find(&format!("{prefix} renamed marker")).await, 1);
    assert_eq!(find(&format!("{prefix} name needle")).await, 0);
}

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires disposable PostgreSQL")]
async fn api_key_owner_filters_compose_with_search_and_limit() {
    let service = database().await;
    let prefix = ulid::Ulid::generate().to_string().to_lowercase();
    let ctx = TrustedAuditContext::admin_control_plane(
        crate::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
        crate::ent::TrustedAuditRequest::from_http(
            ulid::Ulid::generate().to_string(),
            None,
            None,
            None,
        ),
    );
    let user = service
        .create_user(
            Profile::new(format!("{prefix}@example.test"), prefix.clone()),
            CredentialType::Password,
            "hash",
            None,
            ctx.clone(),
        )
        .await
        .unwrap();
    let account = service
        .create_service_account(&prefix, None, None, None, ctx.clone())
        .await
        .unwrap();
    let user_key = service
        .create_user_api_key(
            &user.id,
            &format!("{prefix}-u"),
            "owner needle",
            None,
            None,
            ctx.clone(),
        )
        .await
        .unwrap();
    service
        .create_service_account_api_key(
            &account.id,
            &format!("{prefix}-s"),
            "owner needle",
            None,
            ctx,
        )
        .await
        .unwrap();
    let page = SearchPage {
        query: Some("owner needle"),
        limit: 1,
        ..Default::default()
    };
    let filter = ApiKeyFilter {
        user_id: Some(&user.id),
        owner: Some(ApiKeyOwner::User),
        ..Default::default()
    };
    let rows = service.page_api_keys(&page, &filter).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, user_key.id);
    let filter = ApiKeyFilter {
        user_id: Some(&user.id),
        owner: Some(ApiKeyOwner::ServiceAccount),
        ..Default::default()
    };
    assert!(
        service
            .page_api_keys(&page, &filter)
            .await
            .unwrap()
            .is_empty()
    );
    let page = SearchPage {
        query: Some("missing needle"),
        ..page
    };
    assert!(
        service
            .page_api_keys(
                &page,
                &ApiKeyFilter {
                    service_account_id: Some(&account.id),
                    ..Default::default()
                }
            )
            .await
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn search_migration_indexes_existing_rows_and_keyset_seeks() {
    let service = init("sqlite::memory:").await.unwrap();
    // Apply the migration to a populated database as an upgrade does.
    sqlx::raw_sql(include_str!(
        "../../../../migrations/sqlite/20260613000000_init_schema.sql"
    ))
    .execute(&service.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ('old', 'existing needle')")
        .execute(&service.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/sqlite/20261207092212_admin_search.sql"
    ))
    .execute(&service.pool)
    .await
    .unwrap();
    let rows = service
        .page_organizations(&SearchPage {
            query: Some("needle"),
            limit: 2,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "old");
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "EXPLAIN QUERY PLAN SELECT {} FROM organizations WHERE (created_at, id) < ($1, $2) ORDER BY created_at DESC, id DESC LIMIT 20",
        Organization::COLUMNS
    ))).bind(rows[0].created_at).bind("old").fetch_all(&service.pool).await.unwrap();
    assert!(
        plan.iter().any(|r| r
            .3
            .contains("SEARCH organizations USING INDEX idx_organizations_page")),
        "{plan:?}"
    );
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "EXPLAIN QUERY PLAN SELECT {} FROM organizations WHERE rowid IN (SELECT rowid FROM organizations_search WHERE organizations_search MATCH $1)",
        Organization::COLUMNS
    ))).bind("\"needle\"").fetch_all(&service.pool).await.unwrap();
    assert!(
        plan.iter()
            .any(|r| r.3.contains("VIRTUAL TABLE INDEX") && r.3.contains("M")),
        "{plan:?}"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_search_and_keyset_indexes_are_eligible() {
    let service = database().await;
    let mut tx = service.pool.begin().await.unwrap();
    // Tiny fixtures favor scans. This checks index eligibility, without
    // pretending that a forced plan is a latency measurement.
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "EXPLAIN SELECT {} FROM organizations WHERE name ILIKE '%needle%' ESCAPE '\\'",
        Organization::COLUMNS
    )))
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert!(
        plan.iter()
            .any(|r| r.0.contains("idx_organizations_name_search")),
        "{plan:?}"
    );
    let plan: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "EXPLAIN SELECT {} FROM organizations WHERE (created_at, id) < ($1, $2) ORDER BY created_at DESC, id DESC LIMIT 20",
        Organization::COLUMNS
    ))).bind(Timestamp::now()).bind("position").fetch_all(&mut *tx).await.unwrap();
    assert!(
        plan.iter().any(|r| r.0.contains("idx_organizations_page")),
        "{plan:?}"
    );
}

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires disposable PostgreSQL")]
async fn user_organization_filter_composes_with_search_and_cursor() {
    let service = database().await;
    let prefix = ulid::Ulid::generate().to_string().to_lowercase();
    let ctx = TrustedAuditContext::admin_control_plane(
        crate::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
        crate::ent::TrustedAuditRequest::from_http(
            ulid::Ulid::generate().to_string(),
            None,
            None,
            None,
        ),
    );
    let org = service
        .create_organization(&format!("{prefix}-org"), None, None, ctx.clone())
        .await
        .unwrap();
    let other = service
        .create_organization(&format!("{prefix}-other"), None, None, ctx.clone())
        .await
        .unwrap();

    // Six users: the first three belong to `org`, the next two to `other`, the
    // last to none. Every other user carries the search text.
    let mut users = Vec::new();
    for index in 0..6 {
        let term = if index % 2 == 0 { "needle" } else { "other" };
        let user = service
            .create_user(
                Profile::new(
                    format!("{prefix}-{index}@example.test"),
                    format!("{prefix}-{index}"),
                )
                .given_name(Some(format!("{prefix} {term} {index}"))),
                CredentialType::Password,
                "hash",
                None,
                ctx.clone(),
            )
            .await
            .unwrap();
        users.push(user);
    }
    for (user, organization) in users.iter().zip([
        Some(&org),
        Some(&org),
        Some(&org),
        Some(&other),
        Some(&other),
        None,
    ]) {
        if let Some(organization) = organization {
            service
                .add_user_to_organization(
                    &user.id,
                    &organization.id,
                    "member",
                    OrganizationMembershipMutation::Create,
                    ctx.clone(),
                )
                .await
                .unwrap();
        }
    }

    let org_filter = UserFilter {
        organization_id: Some(&org.id),
    };
    let all = service
        .page_users(
            &SearchPage {
                limit: 1000,
                ..Default::default()
            },
            &UserFilter::default(),
        )
        .await
        .unwrap();
    let all: Vec<_> = all
        .into_iter()
        .filter(|user| user.email.starts_with(&prefix))
        .map(|user| user.id)
        .collect();
    let member_ids = [
        users[0].id.clone(),
        users[1].id.clone(),
        users[2].id.clone(),
    ];
    let needle_ids = [users[0].id.clone(), users[2].id.clone()];
    // The filter keeps the listing's descending (created_at, id) order.
    let members: Vec<_> = all
        .iter()
        .filter(|id| member_ids.contains(id))
        .cloned()
        .collect();
    let filtered: Vec<_> = service
        .page_users(
            &SearchPage {
                limit: 100,
                ..Default::default()
            },
            &org_filter,
        )
        .await
        .unwrap()
        .into_iter()
        .map(|user| user.id)
        .collect();
    assert_eq!(filtered, members);

    let searched: Vec<_> = service
        .page_users(
            &SearchPage {
                query: Some("needle"),
                limit: 100,
                ..Default::default()
            },
            &org_filter,
        )
        .await
        .unwrap()
        .into_iter()
        .filter(|user| user.email.starts_with(&prefix))
        .map(|user| user.id)
        .collect();
    let expected_search: Vec<_> = members
        .iter()
        .filter(|id| needle_ids.contains(id))
        .cloned()
        .collect();
    assert_eq!(searched, expected_search);

    // The cursor pages through the filter's result, not the whole collection.
    let mut paged = Vec::new();
    let mut before: Option<ListCursor> = None;
    loop {
        let rows = service
            .page_users(
                &SearchPage {
                    before: before.as_ref(),
                    limit: 2,
                    ..Default::default()
                },
                &org_filter,
            )
            .await
            .unwrap();
        let Some(last) = rows.last() else { break };
        before = Some(ListCursor {
            created_at: last.created_at,
            id: last.id.clone(),
        });
        paged.extend(rows.into_iter().map(|user| user.id));
        assert!(
            paged.len() <= members.len(),
            "the cursor restarted the page"
        );
    }
    assert_eq!(paged, members);

    let orphan_filter = UserFilter {
        organization_id: Some(&format!("{prefix}-missing")),
    };
    assert!(
        service
            .page_users(
                &SearchPage {
                    limit: 100,
                    ..Default::default()
                },
                &orphan_filter
            )
            .await
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn service_account_attrs_migration_keeps_existing_rows_and_search_triggers() {
    let service = init("sqlite::memory:").await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/sqlite/20260613000000_init_schema.sql"
    ))
    .execute(&service.pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/sqlite/20261207092212_admin_search.sql"
    ))
    .execute(&service.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO service_accounts (id, name, description) VALUES ('old', 'existing needle', 'service account')",
    )
    .execute(&service.pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/sqlite/20270101000000_service_account_attrs.sql"
    ))
    .execute(&service.pool)
    .await
    .unwrap();
    let attrs: String = sqlx::query_scalar("SELECT attrs FROM service_accounts WHERE id = 'old'")
        .fetch_one(&service.pool)
        .await
        .unwrap();
    assert_eq!(attrs, "{}");
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM service_accounts_search WHERE service_accounts_search MATCH '"needle"'"#,
    )
    .fetch_one(&service.pool)
    .await
    .unwrap();
    assert_eq!(count, 1);

    sqlx::query(r#"UPDATE service_accounts SET attrs = '{"quota":"plan"}' WHERE id = 'old'"#)
        .execute(&service.pool)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM service_accounts_search WHERE service_accounts_search MATCH '"needle"'"#,
    )
    .fetch_one(&service.pool)
    .await
    .unwrap();
    assert_eq!(count, 1);

    sqlx::query("UPDATE service_accounts SET name = 'renamed marker' WHERE id = 'old'")
        .execute(&service.pool)
        .await
        .unwrap();
    let old: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM service_accounts_search WHERE service_accounts_search MATCH '"needle"'"#,
    )
    .fetch_one(&service.pool)
    .await
    .unwrap();
    assert_eq!(old, 0);
    let new: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM service_accounts_search WHERE service_accounts_search MATCH '"renamed"'"#,
    )
    .fetch_one(&service.pool)
    .await
    .unwrap();
    assert_eq!(new, 1);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_user_organization_filter_seeks_the_membership_index() {
    let service = init("sqlite::memory:").await.unwrap();
    service.migrate().await.unwrap();
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN SELECT e.id FROM users e WHERE e.id IN (SELECT user_id FROM user_organizations WHERE org_id = $1) ORDER BY e.created_at DESC, e.id DESC LIMIT 20"
    ).bind("org").fetch_all(&service.pool).await.unwrap();
    assert!(
        plan.iter()
            .any(|row| row.3.contains("idx_user_organizations_org_user")),
        "{plan:?}"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_user_organization_filter_seeks_the_membership_index() {
    let service = database().await;
    let mut tx = service.pool.begin().await.unwrap();
    // Tiny fixtures favor scans. This checks index eligibility, without
    // pretending that a forced plan is a latency measurement.
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<(String,)> = sqlx::query_as(
        "EXPLAIN SELECT e.id FROM users e WHERE e.id IN (SELECT user_id FROM user_organizations WHERE org_id = $1) ORDER BY e.created_at DESC, e.id DESC LIMIT 20"
    ).bind("org").fetch_all(&mut *tx).await.unwrap();
    assert!(
        plan.iter()
            .any(|row| row.0.contains("idx_user_organizations_org_user")),
        "{plan:?}"
    );
}

#[tokio::test]
#[cfg_attr(feature = "postgres", ignore = "requires disposable PostgreSQL")]
async fn organization_members_are_searched_and_counted_like_users() {
    let service = database().await;
    let prefix = ulid::Ulid::generate().to_string().to_lowercase();
    let ctx = TrustedAuditContext::admin_control_plane(
        crate::ent::TrustedAdminActor::admin("01JZ000000000000000000000A"),
        crate::ent::TrustedAuditRequest::from_http(
            ulid::Ulid::generate().to_string(),
            None,
            None,
            None,
        ),
    );
    let org = service
        .create_organization(&format!("{prefix}-org"), None, None, ctx.clone())
        .await
        .unwrap();
    let other = service
        .create_organization(&format!("{prefix}-other"), None, None, ctx.clone())
        .await
        .unwrap();

    // The last user matches the same texts from another organization.
    let mut ids = Vec::new();
    for (index, (given, family, organization, role)) in [
        ("Ada 100%", "Needle", &org, "owner"),
        ("Grace_H", "Hopper", &org, "member"),
        ("Needle", "Ωmega", &org, "admin"),
        ("Needle_100%", "Ωmega", &other, "member"),
    ]
    .into_iter()
    .enumerate()
    {
        let user = service
            .create_user(
                Profile::new(
                    format!("{prefix}-{index}@example.test"),
                    format!("nick-{prefix}-{index}"),
                )
                .given_name(Some(given.to_string()))
                .family_name(Some(family.to_string())),
                CredentialType::Password,
                "hash",
                None,
                ctx.clone(),
            )
            .await
            .unwrap();
        service
            .add_user_to_organization(
                &user.id,
                &organization.id,
                role,
                OrganizationMembershipMutation::Create,
                ctx.clone(),
            )
            .await
            .unwrap();
        // Distinct creation times, oldest first, make the order predictable.
        let created: Timestamp = format!("2021-01-0{}T00:00:00Z", index + 1).parse().unwrap();
        sqlx::query("UPDATE users SET created_at = $1 WHERE id = $2")
            .bind(created)
            .bind(&user.id)
            .execute(&service.pool)
            .await
            .unwrap();
        ids.push(user.id);
    }

    let email = format!("{prefix}-1@example");
    let nickname = format!("nick-{prefix}-0");
    for (query, expected) in [
        (None, vec![2, 1, 0]),
        (Some(""), vec![2, 1, 0]),
        (Some("  \t "), vec![2, 1, 0]),
        (Some("needle"), vec![2, 0]),
        (Some("%"), vec![0]),
        (Some("_"), vec![1]),
        (Some("0%"), vec![0]),
        (Some("100%"), vec![0]),
        (Some("e_H"), vec![1]),
        (Some("a 1"), vec![0]),
        (Some("Ω"), vec![2]),
        (Some("Ωmega"), vec![2]),
        (Some(email.as_str()), vec![1]),
        (Some(nickname.as_str()), vec![0]),
        (Some("needle\" OR"), vec![]),
        (Some("\\"), vec![]),
    ] {
        let expected: Vec<&str> = expected
            .into_iter()
            .map(|index| ids[index].as_str())
            .collect();
        let total = service
            .count_organization_users(&org.id, query)
            .await
            .unwrap();
        assert_eq!(total, expected.len() as i64, "{query:?}");

        // Offsets walk the filtered members in the listing's order.
        let mut walked = Vec::new();
        for offset in 0..=total {
            walked.extend(
                service
                    .get_organization_users_paginated(&org.id, query, 1, offset)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|member| member.user.id),
            );
        }
        assert_eq!(walked, expected, "{query:?}");
    }

    let found = service
        .get_organization_users_paginated(&org.id, Some("hopper"), 10, 0)
        .await
        .unwrap();
    let membership = service
        .get_user_organization(&ids[1], &org.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found[0].role, "member");
    assert_eq!(found[0].member_since, membership.member_since);
}
