//! A replica keeps serving while a migration of a newer release adds columns.
use super::*;
use crate::ent::{ApiKeyFilter, InvitationFilter, OutboxPublishPolicy, SearchPage, UserFilter};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::time::Duration;

/// Runs every query that returns the rows of a table. The transaction rolls
/// back, so the same writes can run again.
async fn run_row_queries(db: &Service) -> Result<()> {
    let mut transaction = db.pool.begin().await?;
    let tx = &mut transaction;
    let now = Timestamp::now();
    let empty = serde_json::json!({});
    let page = SearchPage {
        limit: 10,
        ..Default::default()
    };

    let organizations = &db.organization;
    let organization = organizations.create(tx, "name", None, None).await?;
    let org_id = organization.id.as_str();
    organizations.get_by_id(&mut **tx, org_id).await?;
    organizations.get_by_id_for_update(tx, org_id).await?;
    organizations
        .update(tx, org_id, "renamed", None, Some(&empty))
        .await?;
    organizations.page(&mut **tx, &page).await?;

    let users = &db.user;
    let user = users
        .create(tx, User::new("ada@example.com".into(), "ada".into()))
        .await?;
    let user_id = user.id.as_str();
    users.get_by_nickname(&mut **tx, "ada").await?;
    users.get_by_email(&mut **tx, "ada@example.com").await?;
    users.get_by_id(&mut **tx, user_id).await?;
    users.get_by_id_for_update(tx, user_id).await?;
    users.update(tx, user.clone()).await?;
    users.update_attrs(tx, user_id, &empty).await?;
    users.page(&mut **tx, &page, &UserFilter::default()).await?;
    for member_of in [None, Some(org_id)] {
        for before in [None, Some(user_id)] {
            users.page_by_id(&mut **tx, member_of, before, 10).await?;
        }
    }

    organizations
        .add_user(tx, user_id, org_id, "member")
        .await?;
    organizations.get_users(&mut **tx, org_id).await?;
    organizations
        .get_users_paginated(&mut **tx, org_id, None, 10, 0)
        .await?;
    organizations.get_orgs_by_user(&mut **tx, user_id).await?;
    organizations
        .get_membership(&mut **tx, user_id, org_id)
        .await?;
    organizations
        .get_membership_for_update(tx, user_id, org_id)
        .await?;

    db.super_admin.create(tx, user_id).await?;
    db.super_admin.get_by_user_id(&mut **tx, user_id).await?;
    db.super_admin.get_active_users(&mut **tx).await?;

    let credentials = &db.credential;
    credentials
        .create(tx, user_id, CredentialType::Password, "hash")
        .await?;
    credentials
        .get_by_user_id(&mut **tx, user_id, CredentialType::Password)
        .await?;
    credentials.change_password(tx, user_id, "new-hash").await?;
    credentials.get_history(&mut **tx, user_id, 10).await?;

    let accounts = &db.service_account;
    let account = accounts
        .create(tx, "name", None, Some(org_id), None)
        .await?;
    accounts.get_by_id(&mut **tx, &account.id).await?;
    accounts.get_by_id_for_update(tx, &account.id).await?;
    accounts
        .update(tx, &account.id, "renamed", None, None, &empty)
        .await?;
    accounts.page(&mut **tx, &page).await?;

    let keys = &db.api_key;
    let key = keys.create(tx, "key-hash", "label", None).await?;
    keys.link_to_user(tx, &key.id, user_id, Some(org_id))
        .await?;
    keys.get_by_user_id(&mut **tx, user_id).await?;
    keys.get_by_service_account_id(&mut **tx, &account.id)
        .await?;
    keys.get_by_hash(&mut **tx, "key-hash").await?;
    keys.get_auth_by_hash(&mut **tx, "key-hash").await?;
    keys.get_audit_by_id_for_update(tx, &key.id).await?;
    keys.get_by_id(&mut **tx, &key.id).await?;
    keys.update(tx, key).await?;
    keys.page(&mut **tx, &page, &ApiKeyFilter::default())
        .await?;

    let admin_keys = &db.admin_key;
    let admin_key = admin_keys
        .create(tx, "admin-hash", None, Vec::new(), None)
        .await?;
    admin_keys.get_by_hash(&mut **tx, "admin-hash").await?;
    admin_keys.get_by_id(&mut **tx, &admin_key.id).await?;
    admin_keys.get_by_id_for_update(tx, &admin_key.id).await?;
    admin_keys.get_all(&mut **tx, 10, 0).await?;
    admin_keys.update(tx, admin_key).await?;

    let clients = &db.oauth_client;
    let client = OAuthClient::new(
        "client".into(),
        None,
        "name".into(),
        None,
        "none".into(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        empty.clone(),
    );
    clients.create(tx, client.clone()).await?;
    clients.get_by_client_id(&mut **tx, "client").await?;
    clients.get_by_client_id_for_update(tx, "client").await?;
    clients.update(tx, client).await?;
    clients.update_secret_hash(tx, "client", None).await?;
    clients.set_enabled(tx, "client", false).await?;
    clients.page(&mut **tx, &page).await?;

    let consents = &db.oauth_consent;
    let consent = NewOAuthConsent {
        client_id: "client".into(),
        user_id: user_id.into(),
        scopes: Vec::new(),
        audiences: Vec::new(),
        expires_at: None,
        attrs: empty.clone(),
    };
    consents.upsert(tx, consent).await?;
    consents
        .get_active_for_user_client(&mut **tx, user_id, "client", now)
        .await?;
    consents
        .list_active_for_user(&mut **tx, user_id, now)
        .await?;

    let invitations = &db.invitation;
    let invitation = UserInvitation {
        id: "invitation".into(),
        email: "grace@example.com".into(),
        token_hash: "token-hash".into(),
        locale: "en".into(),
        given_name: None,
        family_name: None,
        nickname: None,
        picture: None,
        phone_number: None,
        attrs: empty.clone(),
        organization_id: None,
        role: None,
        client_id: None,
        target_link_uri: None,
        invited_by_type: "admin".into(),
        invited_by: user_id.into(),
        created_at: now,
        sent_at: now,
        expires_at: now,
    };
    invitations.create(tx, invitation).await?;
    invitations.get_by_id(&mut **tx, "invitation").await?;
    invitations.get_by_id_for_update(tx, "invitation").await?;
    invitations
        .get_by_token_hash(&mut **tx, "token-hash")
        .await?;
    invitations
        .resend(tx, "invitation", "new-token-hash", now, now)
        .await?;
    invitations
        .page(&mut **tx, &page, &InvitationFilter::default())
        .await?;
    invitations
        .delete_for_email(tx, "grace@example.com")
        .await?;

    let documents = &db.config_document;
    let document = ConfigDocument {
        id: "document".into(),
        kind: ConfigKind::Gateway.as_str().into(),
        version: 1,
        revision: config_revision("content"),
        content: "content".into(),
        source: ConfigSource::Seed.as_str().into(),
        created_by: None,
        created_at: now,
    };
    documents.insert(tx, &document).await?;
    documents.latest(&mut **tx, ConfigKind::Gateway).await?;
    documents
        .list(&mut **tx, ConfigKind::Gateway, 20, 0)
        .await?;
    documents.get(&mut **tx, ConfigKind::Gateway, 1).await?;

    let event = build_outbox_event(
        &TrustedAuditContext::system_control_plane(),
        now,
        AuditResource::new("organization", org_id),
        "organization.created",
        AuditOperation::Create,
        None,
        None,
        empty,
    )?;
    let policy = OutboxPublishPolicy::new(Duration::from_secs(1), Duration::from_secs(1), 2)?;
    db.outbox.insert(tx, &event).await?;
    db.outbox
        .get_by_event_id(&mut **tx, event.event_id().as_str())
        .await?;
    db.outbox
        .query(&mut **tx, &OutboxEventFilter::default(), 10, 0)
        .await?;
    db.outbox.claim_unpublished(tx, 10).await?;
    db.outbox.claim_republish(tx, 10, &policy, None).await?;
    transaction.rollback().await?;

    db.pending_store_cleanup(None, 10).await?;
    for id in [None, Some("intent")] {
        db.claim_store_cleanup(id).await?;
    }
    Ok(())
}

async fn add_a_column_to_every_table(db: &Service) -> Result<()> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
    )
    .fetch_all(&db.pool)
    .await?;
    for table in tables {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE \"{table}\" ADD COLUMN added_later TEXT"
        )))
        .execute(&db.pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires PostgreSQL with CREATEDB privileges"]
async fn cached_queries_survive_a_new_column_in_every_table() {
    let options: PgConnectOptions = std::env::var("TEST_DATABASE_URL").unwrap().parse().unwrap();
    let control = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await
        .unwrap();
    let database = format!("columns_{}", ulid::Ulid::generate());
    // One connection, with room for every statement: the second run must
    // reuse what the first one prepared.
    let options = options.database(&database).statement_cache_capacity(1000);
    let result: Result<()> = async {
        ensure_database(&options).await?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let db = Service::new(pool);
        let result = async {
            db.migrate().await?;
            run_row_queries(&db).await.context("before the change")?;
            add_a_column_to_every_table(&db).await?;
            run_row_queries(&db).await.context("after the change")
        }
        .await;
        db.pool.close().await;
        result
    }
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{database}\""
    )))
    .execute(&control)
    .await
    .unwrap();
    control.close().await;
    result.unwrap();
}
