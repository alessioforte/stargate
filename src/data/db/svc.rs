use super::service;

use anyhow::Result;
use db::{
    DbStore, InstanceBootstrapResult,
    ent::{
        AdminKey, AdminOverviewStats, ApiKey, ApiKeyAuth, ConfigDocument, ConfigKind,
        ConfigRevision, ConfigSaveOutcome, ConfigSource, ConfigVersionSummary, Credential,
        CredentialHistory, CredentialType, NewOrganizationMembership, OAuthClient, OAuthConsent,
        OrgMember, OrgMembership, Organization, OrganizationMembershipMutation, OutboxEventFilter,
        OutboxEventRow, Profile, ServiceAccount, SuperAdmin, TrustedAuditContext, User,
    },
};

pub async fn get_admin_overview_stats() -> Result<AdminOverviewStats> {
    service().get_admin_overview_stats().await
}

pub async fn get_active_config_document(kind: ConfigKind) -> Result<Option<ConfigDocument>> {
    service().get_active_config_document(kind).await
}

pub async fn list_config_versions(
    kind: ConfigKind,
    limit: i64,
    offset: i64,
) -> Result<Vec<ConfigVersionSummary>> {
    service().list_config_versions(kind, limit, offset).await
}

pub async fn get_config_document(kind: ConfigKind, version: i64) -> Result<Option<ConfigDocument>> {
    service().get_config_document(kind, version).await
}

pub async fn get_config_revisions() -> Result<Vec<ConfigRevision>> {
    service().get_config_revisions().await
}

#[cfg(feature = "postgres")]
pub async fn config_listener() -> Result<db::PgListener> {
    service().config_listener().await
}

pub async fn save_config_document(
    kind: ConfigKind,
    content: String,
    expected_revision: Option<String>,
    source: ConfigSource,
    context: TrustedAuditContext,
) -> Result<ConfigSaveOutcome> {
    service()
        .save_config_document(kind, content, expected_revision, source, context)
        .await
}

// ── Users ───────────────────────────────────────────────────────────────────

pub async fn bootstrap_instance(
    profile: Option<Profile>,
    password_hash: Option<&str>,
    admin_client: OAuthClient,
    ctx: TrustedAuditContext,
) -> Result<InstanceBootstrapResult> {
    service()
        .bootstrap_instance(profile, password_hash, admin_client, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error bootstrapping Stargate: {:?}", e))
}

/// Not logged here: callers log the failures that are errors for them, and
/// resolve some others (a concurrent sign-up that took the nickname or the
/// email first) without failing.
pub async fn create_user(
    profile: Profile,
    credential_type: CredentialType,
    value: &str,
    membership: Option<NewOrganizationMembership>,
    ctx: TrustedAuditContext,
) -> Result<User> {
    service()
        .create_user(profile, credential_type, value, membership, ctx)
        .await
}

/// Resolves a login identifier by its shape: an address matches emails only,
/// anything else matches nicknames only.
pub async fn get_user_by_login(identifier: &str) -> Result<Option<User>> {
    let svc = service();
    svc.get_user_by_login(identifier).await
}

pub async fn get_user_by_nickname(nickname: &str) -> Result<Option<User>> {
    let svc = service();
    svc.get_user_by_nickname(nickname).await
}

pub async fn get_user_by_email(email: &str) -> Result<Option<User>> {
    let svc = service();
    svc.get_user_by_email(email).await
}

pub async fn get_user_by_id(id: &str) -> Result<Option<User>> {
    let svc = service();
    svc.get_user_by_id(id).await
}

pub async fn get_all_users(limit: i64, offset: i64) -> Result<Vec<User>> {
    let svc = service();
    svc.get_all_users(limit, offset).await
}

pub async fn count_users() -> Result<i64> {
    let svc = service();
    svc.count_users().await
}

pub async fn get_super_admin_users() -> Result<Vec<User>> {
    let svc = service();
    svc.get_super_admin_users().await
}

pub async fn get_super_admin_by_user_id(user_id: &str) -> Result<Option<SuperAdmin>> {
    let svc = service();
    svc.get_super_admin_by_user_id(user_id).await
}

pub async fn is_super_admin_user_id(user_id: &str) -> Result<bool> {
    Ok(get_super_admin_by_user_id(user_id).await?.is_some())
}

pub async fn super_admin_exists() -> Result<bool> {
    let svc = service();
    svc.super_admin_exists().await
}

pub async fn search_users(query: &str, limit: i64, offset: i64) -> Result<Vec<User>> {
    let svc = service();
    svc.search_users(query, limit, offset).await
}

pub async fn count_search_users(query: &str) -> Result<i64> {
    let svc = service();
    svc.count_search_users(query).await
}

pub async fn update_user(user: User, ctx: TrustedAuditContext) -> Result<User> {
    service()
        .update_user(user, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error updating user: {:?}", e))
}

pub async fn update_user_locale(
    user_id: &str,
    locale: &str,
    ctx: TrustedAuditContext,
) -> Result<User> {
    service()
        .update_user_locale(user_id, locale, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error updating user locale: {:?}", e))
}

pub async fn delete_user(id: &str, ctx: TrustedAuditContext) -> Result<Vec<String>> {
    service()
        .delete_user(id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error deleting user: {:?}", e))
}

pub async fn change_password(
    user_id: &str,
    new_password: &str,
    ctx: TrustedAuditContext,
) -> Result<Credential> {
    service()
        .change_password(user_id, new_password, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error changing password: {:?}", e))
}

pub async fn get_credential(
    user_id: &str,
    credential_type: CredentialType,
) -> Result<Option<Credential>> {
    let svc = service();
    svc.get_credential(user_id, credential_type).await
}

pub async fn get_credential_history(user_id: &str, limit: i64) -> Result<Vec<CredentialHistory>> {
    service()
        .get_credential_history(user_id, limit)
        .await
        .inspect_err(|e| tracing::error!("Error fetching credential history: {:?}", e))
}

pub async fn rehash_credential(
    user_id: &str,
    old_value: &str,
    new_value: &str,
    ctx: TrustedAuditContext,
) -> Result<bool> {
    service()
        .rehash_credential(user_id, old_value, new_value, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error rehashing credential: {:?}", e))
}

// ── Audit outbox ───────────────────────────────────────────────────────────

pub async fn get_outbox_event_by_id(event_id: &str) -> Result<Option<OutboxEventRow>> {
    service().get_outbox_event_by_id(event_id).await
}

pub async fn query_outbox_events(
    filter: &OutboxEventFilter,
    limit: i64,
    offset: i64,
) -> Result<Vec<OutboxEventRow>> {
    service().query_outbox_events(filter, limit, offset).await
}

pub async fn count_outbox_events(filter: &OutboxEventFilter) -> Result<i64> {
    service().count_outbox_events(filter).await
}

// ── OAuth Clients ──────────────────────────────────────────────────────────

pub async fn create_oauth_client(
    client: OAuthClient,
    ctx: TrustedAuditContext,
) -> Result<OAuthClient> {
    service()
        .create_oauth_client(client, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error creating OAuth client: {:?}", e))
}

pub async fn get_oauth_client_by_client_id(client_id: &str) -> Result<Option<OAuthClient>> {
    let svc = service();
    svc.get_oauth_client_by_client_id(client_id).await
}

pub async fn get_all_oauth_clients(limit: i64, offset: i64) -> Result<Vec<OAuthClient>> {
    let svc = service();
    svc.get_all_oauth_clients(limit, offset).await
}

pub async fn count_oauth_clients() -> Result<i64> {
    let svc = service();
    svc.count_oauth_clients().await
}

pub async fn search_oauth_clients(
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<OAuthClient>> {
    let svc = service();
    svc.search_oauth_clients(query, limit, offset).await
}

pub async fn count_search_oauth_clients(query: &str) -> Result<i64> {
    let svc = service();
    svc.count_search_oauth_clients(query).await
}

pub async fn update_oauth_client(
    client: OAuthClient,
    ctx: TrustedAuditContext,
) -> Result<OAuthClient> {
    service()
        .update_oauth_client(client, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error updating OAuth client: {:?}", e))
}

pub async fn update_oauth_client_secret_hash(
    client_id: &str,
    client_secret_hash: Option<&str>,
    ctx: TrustedAuditContext,
) -> Result<OAuthClient> {
    service()
        .update_oauth_client_secret_hash(client_id, client_secret_hash, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error rotating OAuth client secret: {:?}", e))
}

pub async fn set_oauth_client_enabled(
    client_id: &str,
    enabled: bool,
    ctx: TrustedAuditContext,
) -> Result<OAuthClient> {
    service()
        .set_oauth_client_enabled(client_id, enabled, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error setting OAuth client enabled state: {:?}", e))
}

pub async fn delete_oauth_client(client_id: &str, ctx: TrustedAuditContext) -> Result<()> {
    service()
        .delete_oauth_client(client_id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error deleting OAuth client: {:?}", e))
}

pub async fn get_active_oauth_consent(
    user_id: &str,
    client_id: &str,
) -> Result<Option<OAuthConsent>> {
    let svc = service();
    svc.get_active_oauth_consent(user_id, client_id).await
}

pub async fn list_active_oauth_consents(user_id: &str) -> Result<Vec<OAuthConsent>> {
    service().list_active_oauth_consents(user_id).await
}

pub async fn upsert_oauth_consent(
    consent: OAuthConsent,
    ctx: TrustedAuditContext,
) -> Result<OAuthConsent> {
    service()
        .upsert_oauth_consent(consent, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error saving OAuth consent: {:?}", e))
}

pub async fn revoke_oauth_consent(
    user_id: &str,
    client_id: &str,
    ctx: TrustedAuditContext,
) -> Result<Option<OAuthConsent>> {
    service()
        .revoke_oauth_consent(user_id, client_id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error revoking OAuth consent: {:?}", e))
}

// ── Api Keys ────────────────────────────────────────────────────────────────

pub async fn create_user_api_key(
    user_id: &str,
    key_hash: &str,
    label: &str,
    attrs: Option<serde_json::Value>,
    org_id: Option<&str>,
    ctx: TrustedAuditContext,
) -> Result<ApiKey> {
    service()
        .create_user_api_key(user_id, key_hash, label, attrs, org_id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error creating user API key: {:?}", e))
}

pub async fn create_service_account_api_key(
    service_account_id: &str,
    key_hash: &str,
    label: &str,
    attrs: Option<serde_json::Value>,
    ctx: TrustedAuditContext,
) -> Result<ApiKey> {
    service()
        .create_service_account_api_key(service_account_id, key_hash, label, attrs, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error creating service account API key: {:?}", e))
}

pub async fn get_api_key_by_hash(key_hash: &str) -> Result<Option<ApiKey>> {
    let svc = service();
    svc.get_api_key_by_hash(key_hash).await
}

pub async fn get_api_key_auth_by_hash(key_hash: &str) -> Result<Option<ApiKeyAuth>> {
    let svc = service();
    svc.get_api_key_auth_by_hash(key_hash).await
}

pub async fn get_api_key_by_id(id: &str) -> Result<Option<ApiKey>> {
    let svc = service();
    svc.get_api_key_by_id(id).await
}

pub async fn get_api_key_user_id(id: &str) -> Result<Option<String>> {
    service().get_api_key_user_id(id).await
}

pub async fn get_all_api_keys(limit: i64, offset: i64) -> Result<Vec<ApiKey>> {
    let svc = service();
    svc.get_all_api_keys(limit, offset).await
}

pub async fn get_api_keys_by_user_id(user_id: &str) -> Result<Vec<ApiKey>> {
    let svc = service();
    svc.get_api_keys_by_user_id(user_id).await
}

pub async fn get_all_user_api_keys(limit: i64, offset: i64) -> Result<Vec<ApiKey>> {
    let svc = service();
    svc.get_all_user_api_keys(limit, offset).await
}

pub async fn count_user_api_keys() -> Result<i64> {
    let svc = service();
    svc.count_user_api_keys().await
}

pub async fn get_api_keys_by_service_account_id(service_account_id: &str) -> Result<Vec<ApiKey>> {
    let svc = service();
    svc.get_api_keys_by_service_account_id(service_account_id)
        .await
}

pub async fn get_all_service_account_api_keys(limit: i64, offset: i64) -> Result<Vec<ApiKey>> {
    let svc = service();
    svc.get_all_service_account_api_keys(limit, offset).await
}

pub async fn count_service_account_api_keys() -> Result<i64> {
    let svc = service();
    svc.count_service_account_api_keys().await
}

pub async fn count_api_keys() -> Result<i64> {
    let svc = service();
    svc.count_api_keys().await
}

pub async fn search_api_keys(query: &str, limit: i64, offset: i64) -> Result<Vec<ApiKey>> {
    let svc = service();
    svc.search_api_keys(query, limit, offset).await
}

pub async fn count_search_api_keys(query: &str) -> Result<i64> {
    let svc = service();
    svc.count_search_api_keys(query).await
}

pub async fn update_api_key(api_key: ApiKey, ctx: TrustedAuditContext) -> Result<ApiKey> {
    service()
        .update_api_key(api_key, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error updating API key: {:?}", e))
}

pub async fn revoke_api_key(id: &str, ctx: TrustedAuditContext) -> Result<()> {
    service()
        .revoke_api_key(id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error revoking API key: {:?}", e))
}

pub async fn delete_api_key(id: &str, ctx: TrustedAuditContext) -> Result<()> {
    service()
        .delete_api_key(id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error deleting API key: {:?}", e))
}

// ── Admin Keys ──────────────────────────────────────────────────────────────

pub async fn create_admin_key(
    key_hash: &str,
    label: Option<String>,
    permissions: Vec<String>,
    allowed_listeners: Option<Vec<String>>,
    ctx: TrustedAuditContext,
) -> Result<AdminKey> {
    service()
        .create_admin_key(key_hash, label, permissions, allowed_listeners, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error creating admin key: {:?}", e))
}

pub async fn get_admin_key_by_hash(key_hash: &str) -> Result<Option<AdminKey>> {
    let svc = service();
    svc.get_admin_key_by_hash(key_hash).await
}

pub async fn get_admin_key_by_id(id: &str) -> Result<Option<AdminKey>> {
    let svc = service();
    svc.get_admin_key_by_id(id).await
}

pub async fn get_all_admin_keys(limit: i64, offset: i64) -> Result<Vec<AdminKey>> {
    let svc = service();
    svc.get_all_admin_keys(limit, offset).await
}

pub async fn count_admin_keys() -> Result<i64> {
    let svc = service();
    svc.count_admin_keys().await
}

pub async fn update_admin_key(admin_key: AdminKey, ctx: TrustedAuditContext) -> Result<AdminKey> {
    service()
        .update_admin_key(admin_key, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error updating admin key: {:?}", e))
}

pub async fn revoke_admin_key(id: &str, ctx: TrustedAuditContext) -> Result<()> {
    service()
        .revoke_admin_key(id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error revoking admin key: {:?}", e))
}

pub async fn delete_admin_key(id: &str, ctx: TrustedAuditContext) -> Result<()> {
    service()
        .delete_admin_key(id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error deleting admin key: {:?}", e))
}

// ── Service Accounts ────────────────────────────────────────────────────────

pub async fn create_service_account(
    name: &str,
    description: Option<&str>,
    org_id: Option<&str>,
    ctx: TrustedAuditContext,
) -> Result<ServiceAccount> {
    service()
        .create_service_account(name, description, org_id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error creating service account: {:?}", e))
}

pub async fn get_service_account_by_id(id: &str) -> Result<Option<ServiceAccount>> {
    let svc = service();
    svc.get_service_account_by_id(id).await
}

pub async fn get_all_service_accounts(limit: i64, offset: i64) -> Result<Vec<ServiceAccount>> {
    let svc = service();
    svc.get_all_service_accounts(limit, offset).await
}

pub async fn count_service_accounts() -> Result<i64> {
    let svc = service();
    svc.count_service_accounts().await
}

pub async fn search_service_accounts(
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<ServiceAccount>> {
    let svc = service();
    svc.search_service_accounts(query, limit, offset).await
}

pub async fn count_search_service_accounts(query: &str) -> Result<i64> {
    let svc = service();
    svc.count_search_service_accounts(query).await
}

pub async fn update_service_account(
    id: &str,
    name: &str,
    description: Option<&str>,
    ctx: TrustedAuditContext,
) -> Result<ServiceAccount> {
    service()
        .update_service_account(id, name, description, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error updating service account: {:?}", e))
}

pub async fn delete_service_account(id: &str, ctx: TrustedAuditContext) -> Result<Vec<String>> {
    service()
        .delete_service_account(id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error deleting service account: {:?}", e))
}

// ── Organizations ───────────────────────────────────────────────────────────

pub async fn create_organization(
    name: &str,
    description: Option<&str>,
    attrs: Option<&serde_json::Value>,
    ctx: TrustedAuditContext,
) -> Result<Organization> {
    service()
        .create_organization(name, description, attrs, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error creating organization: {:?}", e))
}

pub async fn get_organization_by_id(id: &str) -> Result<Option<Organization>> {
    let svc = service();
    svc.get_organization_by_id(id).await
}

pub async fn get_all_organizations(limit: i64, offset: i64) -> Result<Vec<Organization>> {
    let svc = service();
    svc.get_all_organizations(limit, offset).await
}

pub async fn count_organizations() -> Result<i64> {
    let svc = service();
    svc.count_organizations().await
}

pub async fn search_organizations(
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<Organization>> {
    let svc = service();
    svc.search_organizations(query, limit, offset).await
}

pub async fn count_search_organizations(query: &str) -> Result<i64> {
    let svc = service();
    svc.count_search_organizations(query).await
}

pub async fn update_organization(
    id: &str,
    name: &str,
    description: Option<&str>,
    attrs: Option<&serde_json::Value>,
    ctx: TrustedAuditContext,
) -> Result<Organization> {
    service()
        .update_organization(id, name, description, attrs, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error updating organization: {:?}", e))
}

pub async fn delete_organization(id: &str, ctx: TrustedAuditContext) -> Result<Vec<String>> {
    service()
        .delete_organization(id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error deleting organization: {:?}", e))
}

pub async fn add_user_to_organization(
    user_id: &str,
    org_id: &str,
    role: &str,
    mutation: OrganizationMembershipMutation,
    ctx: TrustedAuditContext,
) -> Result<()> {
    service()
        .add_user_to_organization(user_id, org_id, role, mutation, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error adding user to organization: {:?}", e))
}

pub async fn remove_user_from_organization(
    user_id: &str,
    org_id: &str,
    ctx: TrustedAuditContext,
) -> Result<Vec<String>> {
    service()
        .remove_user_from_organization(user_id, org_id, ctx)
        .await
        .inspect_err(|e| tracing::error!("Error removing user from organization: {:?}", e))
}

pub async fn organization_has_super_admin(org_id: &str) -> Result<bool> {
    service().organization_has_super_admin(org_id).await
}

pub async fn get_organization_users(org_id: &str) -> Result<Vec<OrgMember>> {
    let svc = service();
    svc.get_organization_users(org_id).await
}

pub async fn get_organization_users_paginated(
    org_id: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<OrgMember>> {
    let svc = service();
    svc.get_organization_users_paginated(org_id, limit, offset)
        .await
}

pub async fn count_organization_users(org_id: &str) -> Result<i64> {
    let svc = service();
    svc.count_organization_users(org_id).await
}

pub async fn get_user_organizations(user_id: &str) -> Result<Vec<OrgMembership>> {
    let svc = service();
    svc.get_user_organizations(user_id).await
}

pub async fn get_user_organization(user_id: &str, org_id: &str) -> Result<Option<OrgMembership>> {
    let svc = service();
    svc.get_user_organization(user_id, org_id).await
}
