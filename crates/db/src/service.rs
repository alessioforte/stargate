mod cleanup;
#[cfg(all(test, feature = "postgres"))]
mod column_tests;
mod invitation;
#[cfg(test)]
mod invitation_tests;
mod listing;
#[cfg(test)]
mod listing_tests;
#[cfg(test)]
mod organization_tests;
mod outbox_recovery;
use super::repo::{
    AdminKeyRepository, AdminOverviewRepository, ApiKeyRepository, ConfigDocumentRepository,
    CredentialRepository, OAuthClientRepository, OAuthConsentRepository, OrganizationRepository,
    OutboxRepository, QuotaRepository, ServiceAccountRepository, SuperAdminRepository,
    UserInvitationRepository, UserRepository,
};
use crate::Timestamp;
use crate::backend::Pool;
use crate::db::{DbStore, InstanceBootstrapResult};
use crate::ent::StoreCleanupAction;
use crate::ent::{
    AdminKey, AdminOverviewStats, ApiKey, ApiKeyAuth, AuditId, AuditOperation, AuditResource,
    AuditScopeSelector, ConfigDocument, ConfigKind, ConfigRevision, ConfigSaveOutcome,
    ConfigSource, ConfigVersionSummary, Credential, CredentialType, InvitationCompletionError,
    NewOAuthConsent, NewOrganizationMembership, NewUserInvitation, OAuthClient,
    OAuthClientSuperAdminRequired, OAuthConsent, OrgMember, OrgMembership, Organization,
    OrganizationMembershipMutation, OutboxEventFilter, OutboxEventRow, Profile, ServiceAccount,
    SuperAdmin, TrustedAuditContext, User, UserInvitation, ValidatedAuditEvent, canonical_email,
    canonical_nickname, config_revision,
};
use crate::repo::ApiKeyAuditRecord;
use anyhow::{Context, Result, bail, ensure};
pub use cleanup::StoreCleanupClaim;
use serde::Serialize;
use serde_json::Value as JsonValue;

#[cfg(feature = "postgres")]
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/postgres");

#[cfg(feature = "sqlite")]
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/sqlite");

/// A non-transactional diagnostic sample of the connection pool.
#[derive(Debug, Clone, Copy)]
pub struct PoolStats {
    pub idle: u32,
    pub in_use: u32,
    pub max: u32,
}

#[derive(Clone)]
pub struct Service {
    pool: Pool,
    admin_key: AdminKeyRepository,
    admin_overview: AdminOverviewRepository,
    user: UserRepository,
    invitation: UserInvitationRepository,
    credential: CredentialRepository,
    oauth_client: OAuthClientRepository,
    oauth_consent: OAuthConsentRepository,
    config_document: ConfigDocumentRepository,
    api_key: ApiKeyRepository,
    outbox: OutboxRepository,
    service_account: ServiceAccountRepository,
    organization: OrganizationRepository,
    super_admin: SuperAdminRepository,
    quota: QuotaRepository,
}

impl Service {
    pub fn new(pool: Pool) -> Self {
        Self {
            pool,
            admin_key: AdminKeyRepository::new(),
            admin_overview: AdminOverviewRepository::new(),
            user: UserRepository::new(),
            invitation: UserInvitationRepository::new(),
            credential: CredentialRepository::new(),
            oauth_client: OAuthClientRepository::new(),
            oauth_consent: OAuthConsentRepository::new(),
            config_document: ConfigDocumentRepository::new(),
            api_key: ApiKeyRepository::new(),
            outbox: OutboxRepository::new(),
            service_account: ServiceAccountRepository::new(),
            organization: OrganizationRepository::new(),
            super_admin: SuperAdminRepository::new(),
            quota: QuotaRepository::new(),
        }
    }

    /// Reserve a durable quota batch. See [`QuotaRepository::reserve`].
    pub async fn reserve_quota(
        &self,
        reservation: crate::repo::QuotaReservation<'_>,
    ) -> Result<crate::repo::QuotaReserved> {
        self.quota.reserve(&self.pool, reservation).await
    }

    pub async fn activate_quota_definitions(
        &self,
        version: i64,
        definitions: &[(&str, &str)],
    ) -> Result<()> {
        self.quota.activate(&self.pool, version, definitions).await
    }

    /// Delete one batch of durable quota balances whose owner no longer
    /// exists. See [`QuotaRepository::prune_orphaned`].
    pub async fn prune_orphaned_quotas(&self) -> Result<u64> {
        self.quota.prune_orphaned(&self.pool).await
    }

    pub fn pool_stats(&self) -> PoolStats {
        let size = self.pool.size();
        // Pool operations can race these independent atomic reads. Clamp idle
        // to the sampled size so diagnostic arithmetic cannot underflow.
        let idle = self.pool.num_idle().min(size as usize) as u32;
        PoolStats {
            idle,
            in_use: size - idle,
            max: self.pool.options().get_max_connections(),
        }
    }

    pub async fn migrate(&self) -> Result<()> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    /// Verify the embedded migrations have been applied without modifying the database.
    pub async fn verify_schema(&self) -> Result<()> {
        #[cfg(feature = "postgres")]
        let exists_query = "SELECT COUNT(*) FROM pg_catalog.pg_class WHERE oid = to_regclass('_sqlx_migrations') AND relkind IN ('r', 'p')";
        #[cfg(feature = "sqlite")]
        let exists_query =
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'";
        let exists: i64 = sqlx::query_scalar(exists_query)
            .fetch_one(&self.pool)
            .await?;
        if exists == 0 {
            bail!("database schema is behind this binary: run `stargate db migrate`");
        }
        let applied: std::collections::HashMap<i64, Vec<u8>> = sqlx::query_as::<_, (i64, Vec<u8>)>(
            "SELECT version, checksum FROM _sqlx_migrations WHERE success = true",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect();
        for migration in MIGRATOR
            .iter()
            .filter(|migration| !migration.migration_type.is_down_migration())
        {
            let Some(checksum) = applied.get(&migration.version) else {
                bail!("database schema is behind this binary: run `stargate db migrate`");
            };
            if checksum.as_slice() != migration.checksum.as_ref() {
                bail!(
                    "migration {} was previously applied but has been modified (checksum mismatch)",
                    migration.version
                );
            }
        }
        Ok(())
    }

    /// Test-only: move the password's change timestamp so suites can exercise
    /// expiry without waiting. No request path exposes a credential timestamp.
    #[cfg(feature = "test-support")]
    pub async fn set_credential_updated_at(
        &self,
        user_id: &str,
        updated_at: Timestamp,
    ) -> Result<u64> {
        let result = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {} SET updated_at = $1 WHERE user_id = $2 AND type = $3",
            crate::repo::CREDENTIAL
        )))
        .bind(updated_at)
        .bind(user_id)
        .bind(CredentialType::Password)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Read the attributes and selected membership role in one SQL snapshot.
    pub async fn session_profile(
        &self,
        user_id: &str,
        org_id: Option<&str>,
    ) -> Result<Option<(JsonValue, Option<String>)>> {
        Ok(sqlx::query_as(
            "SELECT u.attrs, m.role FROM users u
             LEFT JOIN user_organizations m ON m.user_id = u.id AND m.org_id = $2
             WHERE u.id = $1",
        )
        .bind(user_id)
        .bind(org_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// A keyset page of users in descending id order, strictly before
    /// `before`, optionally only the members of `org_id`.
    pub async fn users_before(
        &self,
        org_id: Option<&str>,
        before: Option<&str>,
        limit: i64,
    ) -> Result<Vec<User>> {
        self.user
            .page_by_id(&self.pool, org_id, before, limit)
            .await
    }

    /// Lightweight connectivity check — executes `SELECT 1`.
    pub async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    #[cfg(feature = "postgres")]
    pub async fn config_listener(&self) -> Result<crate::PgListener> {
        let mut listener = crate::PgListener::connect_with(&self.pool).await?;
        listener.listen(crate::CONFIG_CHANNEL).await?;
        Ok(listener)
    }
}

#[derive(Serialize)]
struct UserAuditSnapshot<'a> {
    email: &'a str,
    nickname: &'a str,
}

impl<'a> From<&'a User> for UserAuditSnapshot<'a> {
    fn from(user: &'a User) -> Self {
        Self {
            email: &user.email,
            nickname: &user.nickname,
        }
    }
}

#[derive(Serialize)]
struct SuperAdminAuditSnapshot<'a> {
    user_id: &'a str,
    active: bool,
}

impl<'a> From<&'a SuperAdmin> for SuperAdminAuditSnapshot<'a> {
    fn from(super_admin: &'a SuperAdmin) -> Self {
        Self {
            user_id: &super_admin.user_id,
            active: super_admin.active,
        }
    }
}

#[derive(Serialize)]
struct OrganizationAuditSnapshot<'a> {
    name: &'a str,
}

impl<'a> From<&'a Organization> for OrganizationAuditSnapshot<'a> {
    fn from(organization: &'a Organization) -> Self {
        Self {
            name: &organization.name,
        }
    }
}

#[derive(Serialize)]
struct OrganizationMembershipAuditSnapshot<'a> {
    organization_id: &'a str,
    user_id: &'a str,
    role: &'a str,
}

#[derive(Serialize)]
struct OAuthClientAuditSnapshot<'a> {
    name: &'a str,
    enabled: bool,
    token_endpoint_auth_method: &'a str,
    grant_types: &'a [String],
    response_types: &'a [String],
    redirect_uris: &'a [String],
    post_logout_redirect_uris: &'a [String],
    backchannel_logout_uri: Option<&'a str>,
    backchannel_logout_session_required: bool,
    initiate_login_uri: Option<&'a str>,
    /// Key ids only; the keys themselves are public but bulky.
    jwks_key_ids: Vec<&'a str>,
    jwks_uri: Option<&'a str>,
    scopes: &'a [String],
    audiences: &'a [String],
}

impl<'a> From<&'a OAuthClient> for OAuthClientAuditSnapshot<'a> {
    fn from(client: &'a OAuthClient) -> Self {
        Self {
            name: &client.name,
            enabled: client.enabled,
            token_endpoint_auth_method: &client.token_endpoint_auth_method,
            grant_types: client.grant_types.as_slice(),
            response_types: client.response_types.as_slice(),
            redirect_uris: client.redirect_uris.as_slice(),
            post_logout_redirect_uris: client.post_logout_redirect_uris.as_slice(),
            backchannel_logout_uri: client.backchannel_logout_uri.as_deref(),
            backchannel_logout_session_required: client.backchannel_logout_session_required,
            initiate_login_uri: client.initiate_login_uri.as_deref(),
            jwks_key_ids: client
                .jwks
                .as_ref()
                .and_then(|jwks| jwks.get("keys"))
                .and_then(|keys| keys.as_array())
                .map(|keys| {
                    keys.iter()
                        .filter_map(|key| key.get("kid").and_then(|kid| kid.as_str()))
                        .collect()
                })
                .unwrap_or_default(),
            jwks_uri: client.jwks_uri.as_deref(),
            scopes: client.scopes.as_slice(),
            audiences: client.audiences.as_slice(),
        }
    }
}

#[derive(Serialize)]
struct OAuthConsentAuditSnapshot<'a> {
    client_id: &'a str,
    user_id: &'a str,
    scopes: &'a [String],
    audiences: &'a [String],
    revoked: bool,
}

impl<'a> From<&'a OAuthConsent> for OAuthConsentAuditSnapshot<'a> {
    fn from(consent: &'a OAuthConsent) -> Self {
        Self {
            client_id: &consent.client_id,
            user_id: &consent.user_id,
            scopes: consent.scopes.as_slice(),
            audiences: consent.audiences.as_slice(),
            revoked: consent.revoked_at.is_some(),
        }
    }
}

#[derive(Serialize)]
struct ApiKeyAuditSnapshot<'a> {
    label: &'a str,
    revoked: bool,
    owner_type: &'a str,
    owner_id: &'a str,
    organization_id: Option<&'a str>,
}

impl<'a> From<&'a ApiKeyAuditRecord> for ApiKeyAuditSnapshot<'a> {
    fn from(record: &'a ApiKeyAuditRecord) -> Self {
        Self {
            label: &record.api_key.label,
            revoked: record.api_key.revoked,
            owner_type: &record.owner_type,
            owner_id: &record.owner_id,
            organization_id: record.org_id.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct AdminKeyAuditSnapshot<'a> {
    label: Option<&'a str>,
    permissions: &'a [String],
    allowed_listeners: Option<&'a [String]>,
    revoked: bool,
}

impl<'a> From<&'a AdminKey> for AdminKeyAuditSnapshot<'a> {
    fn from(admin_key: &'a AdminKey) -> Self {
        Self {
            label: admin_key.label.as_deref(),
            permissions: admin_key.permissions.as_slice(),
            allowed_listeners: admin_key.allowed_listeners.as_deref().map(Vec::as_slice),
            revoked: admin_key.revoked,
        }
    }
}

#[derive(Serialize)]
struct ServiceAccountAuditSnapshot<'a> {
    name: &'a str,
    organization_id: Option<&'a str>,
}

impl<'a> From<&'a ServiceAccount> for ServiceAccountAuditSnapshot<'a> {
    fn from(account: &'a ServiceAccount) -> Self {
        Self {
            name: &account.name,
            organization_id: account.org_id.as_deref(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfigDocumentAuditSnapshot<'a> {
    kind: &'a str,
    version: i64,
    revision: &'a str,
    size_bytes: usize,
}

impl<'a> From<&'a ConfigDocument> for ConfigDocumentAuditSnapshot<'a> {
    fn from(document: &'a ConfigDocument) -> Self {
        Self {
            kind: &document.kind,
            version: document.version,
            revision: &document.revision,
            size_bytes: document.content.len(),
        }
    }
}

fn snapshot(value: impl Serialize) -> Result<JsonValue> {
    serde_json::to_value(value).context("failed to serialize safe audit snapshot")
}

#[allow(clippy::too_many_arguments)]
fn build_outbox_event(
    context: &TrustedAuditContext,
    occurred_at: Timestamp,
    resource: AuditResource,
    action: &'static str,
    operation: AuditOperation,
    before: Option<JsonValue>,
    after: Option<JsonValue>,
    metadata: JsonValue,
) -> Result<ValidatedAuditEvent> {
    build_outbox_event_for_operation(
        context,
        occurred_at,
        resource,
        action,
        operation,
        before,
        after,
        metadata,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_outbox_event_for_operation(
    context: &TrustedAuditContext,
    occurred_at: Timestamp,
    resource: AuditResource,
    action: &'static str,
    operation: AuditOperation,
    before: Option<JsonValue>,
    after: Option<JsonValue>,
    metadata: JsonValue,
    operation_id: Option<&AuditId>,
) -> Result<ValidatedAuditEvent> {
    let mut builder = context
        .raw_event_builder(occurred_at)
        .resource(resource)
        .action(action)
        .operation(operation)
        .metadata(metadata);
    if let Some(operation_id) = operation_id {
        builder = builder.operation_id(operation_id.clone());
    }
    if let Some(before) = before {
        builder = builder.before(before);
    }
    if let Some(after) = after {
        builder = builder.after(after);
    }
    Ok(builder.build()?)
}

fn user_event_source(context: &TrustedAuditContext) -> Result<&'static str> {
    match (context.actor().actor_type(), context.boundary().scope()) {
        ("admin" | "admin_key", AuditScopeSelector::ControlPlane) => Ok("admin_api"),
        ("anonymous", AuditScopeSelector::Application) => Ok("signup"),
        ("external_identity", AuditScopeSelector::Application) => {
            let actor_id = context
                .actor()
                .id()
                .context("external identity audit actor requires an id")?;
            if actor_id.starts_with("github:") {
                Ok("github")
            } else if actor_id.starts_with("google:") {
                Ok("google")
            } else {
                bail!("unsupported external identity audit actor")
            }
        }
        _ => bail!("actor and scope are not approved for a user audit producer"),
    }
}

fn ensure_admin_control_plane(context: &TrustedAuditContext) -> Result<()> {
    ensure!(
        matches!(context.actor().actor_type(), "admin" | "admin_key")
            && matches!(context.boundary().scope(), AuditScopeSelector::ControlPlane),
        "admin producer requires an authenticated admin control-plane context"
    );
    Ok(())
}

/// An admin key cannot mutate a client whose attrs require a super-admin.
/// The provider supplies the predicate so the rule lives in one place.
fn ensure_oauth_client_mutation_allowed(
    context: &TrustedAuditContext,
    attrs: &JsonValue,
    requires_super_admin: for<'a> fn(&'a JsonValue) -> bool,
) -> Result<()> {
    if context.actor().actor_type() != "admin" && requires_super_admin(attrs) {
        return Err(OAuthClientSuperAdminRequired.into());
    }
    Ok(())
}

fn api_key_event_source(context: &TrustedAuditContext) -> Result<&'static str> {
    match (context.actor().actor_type(), context.boundary().scope()) {
        ("admin" | "admin_key", AuditScopeSelector::ControlPlane) => Ok("admin_api"),
        (
            "admin" | "admin_key" | "service",
            AuditScopeSelector::Application | AuditScopeSelector::Organization { .. },
        ) => Ok("oauth_revoke"),
        _ => bail!("actor and scope are not approved for an API-key audit producer"),
    }
}

fn ensure_api_key_owner(record: &ApiKeyAuditRecord) -> Result<()> {
    ensure!(
        matches!(record.owner_type.as_str(), "user" | "service_account")
            && !record.owner_id.trim().is_empty(),
        "API key audit requires a persisted owner binding"
    );
    Ok(())
}

fn ensure_api_key_scope(
    context: &TrustedAuditContext,
    record: &ApiKeyAuditRecord,
    source: &str,
) -> Result<()> {
    if source == "admin_api" {
        return ensure_admin_control_plane(context);
    }

    match (record.org_id.as_deref(), context.boundary().scope()) {
        (None, AuditScopeSelector::Application) => Ok(()),
        (Some(persisted), AuditScopeSelector::Organization { organization_id })
            if persisted == organization_id =>
        {
            Ok(())
        }
        _ => bail!("OAuth revoke audit scope must match persisted API-key ownership"),
    }
}

fn ensure_password_change_context(context: &TrustedAuditContext) -> Result<()> {
    ensure!(
        context.actor().actor_type() == "user"
            && matches!(context.boundary().scope(), AuditScopeSelector::Application),
        "password change requires an authenticated user application context"
    );
    Ok(())
}

/// Consent is granted and revoked only by the user it belongs to.
fn ensure_consent_owner_context(context: &TrustedAuditContext, user_id: &str) -> Result<()> {
    ensure!(
        context.actor().actor_type() == "user"
            && context.actor().id() == Some(user_id)
            && matches!(context.boundary().scope(), AuditScopeSelector::Application),
        "OAuth consent changes require the consenting user's application context"
    );
    Ok(())
}

fn ensure_credential_rehash_context(context: &TrustedAuditContext) -> Result<()> {
    ensure!(
        context.actor().actor_type() == "system"
            && matches!(context.boundary().scope(), AuditScopeSelector::Application)
            && context.request().is_none(),
        "credential rehash requires a background system application context"
    );
    Ok(())
}

fn ensure_super_admin_bootstrap_context(context: &TrustedAuditContext) -> Result<()> {
    ensure!(
        context.actor().actor_type() == "system"
            && matches!(context.boundary().scope(), AuditScopeSelector::ControlPlane)
            && context.request().is_none(),
        "super-admin bootstrap requires a background system control-plane context"
    );
    Ok(())
}

fn ensure_config_system_context(context: &TrustedAuditContext) -> Result<()> {
    ensure!(
        context.actor().actor_type() == "system"
            && matches!(context.boundary().scope(), AuditScopeSelector::ControlPlane)
            && context.request().is_none(),
        "configuration seed and import require a background system control-plane context"
    );
    Ok(())
}

fn oauth_client_bootstrap_mismatches(
    existing: &OAuthClient,
    desired: &OAuthClient,
) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if existing.client_secret_hash != desired.client_secret_hash {
        fields.push("client_secret");
    }
    if existing.name != desired.name {
        fields.push("name");
    }
    if existing.description != desired.description {
        fields.push("description");
    }
    if existing.enabled != desired.enabled {
        fields.push("enabled");
    }
    if existing.token_endpoint_auth_method != desired.token_endpoint_auth_method {
        fields.push("token_endpoint_auth_method");
    }
    if existing.grant_types != desired.grant_types {
        fields.push("grant_types");
    }
    if existing.response_types != desired.response_types {
        fields.push("response_types");
    }
    if existing.redirect_uris != desired.redirect_uris {
        fields.push("redirect_uris");
    }
    if existing.scopes != desired.scopes {
        fields.push("scopes");
    }
    if existing.audiences != desired.audiences {
        fields.push("audiences");
    }
    if existing.attrs != desired.attrs {
        fields.push("attrs");
    }
    fields
}

fn user_changed_fields(before: &User, after: &User) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if before.email != after.email {
        fields.push("email");
    }
    if before.nickname != after.nickname {
        fields.push("nickname");
    }
    if before.given_name != after.given_name {
        fields.push("given_name");
    }
    if before.family_name != after.family_name {
        fields.push("family_name");
    }
    if before.picture != after.picture {
        fields.push("picture");
    }
    if before.phone_number != after.phone_number {
        fields.push("phone_number");
    }
    if before.attrs != after.attrs {
        fields.push("attrs");
    }
    fields
}

fn organization_changed_fields(before: &Organization, after: &Organization) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if before.name != after.name {
        fields.push("name");
    }
    if before.description != after.description {
        fields.push("description");
    }
    if before.attrs != after.attrs {
        fields.push("attrs");
    }
    fields
}

fn oauth_client_changed_fields(before: &OAuthClient, after: &OAuthClient) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if before.name != after.name {
        fields.push("name");
    }
    if before.description != after.description {
        fields.push("description");
    }
    if before.token_endpoint_auth_method != after.token_endpoint_auth_method {
        fields.push("token_endpoint_auth_method");
    }
    if before.grant_types != after.grant_types {
        fields.push("grant_types");
    }
    if before.response_types != after.response_types {
        fields.push("response_types");
    }
    if before.redirect_uris != after.redirect_uris {
        fields.push("redirect_uris");
    }
    if before.post_logout_redirect_uris != after.post_logout_redirect_uris {
        fields.push("post_logout_redirect_uris");
    }
    if before.backchannel_logout_uri != after.backchannel_logout_uri {
        fields.push("backchannel_logout_uri");
    }
    if before.backchannel_logout_session_required != after.backchannel_logout_session_required {
        fields.push("backchannel_logout_session_required");
    }
    if before.initiate_login_uri != after.initiate_login_uri {
        fields.push("initiate_login_uri");
    }
    if before.jwks != after.jwks {
        fields.push("jwks");
    }
    if before.jwks_uri != after.jwks_uri {
        fields.push("jwks_uri");
    }
    if before.scopes != after.scopes {
        fields.push("scopes");
    }
    if before.audiences != after.audiences {
        fields.push("audiences");
    }
    if before.attrs != after.attrs {
        fields.push("attrs");
    }
    fields
}

fn service_account_changed_fields(
    before: &ServiceAccount,
    after: &ServiceAccount,
) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if before.name != after.name {
        fields.push("name");
    }
    if before.description != after.description {
        fields.push("description");
    }
    if before.attrs != after.attrs {
        fields.push("attrs");
    }
    fields
}

impl Service {
    pub async fn outbox_backlog(&self) -> Result<crate::ent::OutboxBacklog> {
        self.outbox.backlog(&self.pool).await
    }

    #[cfg(feature = "postgres")]
    pub async fn prune_published_outbox(&self, before: crate::Timestamp) -> Result<u64> {
        self.outbox.prune_published(&self.pool, before).await
    }

    pub async fn acknowledge_outbox_events(
        &self,
        acknowledgements: &[crate::ent::ArchiveAcknowledgement],
    ) -> Result<crate::ent::ArchiveAcknowledgementResult> {
        let mut tx = self.pool.begin().await?;
        let result = self.outbox.acknowledge(&mut tx, acknowledgements).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn outbox_archive_backlog(
        &self,
        max_attempts: i32,
    ) -> Result<crate::ent::OutboxArchiveBacklog> {
        self.outbox.archive_backlog(&self.pool, max_attempts).await
    }

    #[cfg(feature = "postgres")]
    pub async fn prune_archived_outbox(&self, before: crate::Timestamp) -> Result<u64> {
        self.outbox.prune_archived(&self.pool, before).await
    }

    pub async fn get_outbox_event_by_id(&self, event_id: &str) -> Result<Option<OutboxEventRow>> {
        self.outbox.get_by_event_id(&self.pool, event_id).await
    }

    pub async fn query_outbox_events(
        &self,
        filter: &OutboxEventFilter,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<OutboxEventRow>> {
        self.outbox.query(&self.pool, filter, limit, offset).await
    }

    pub async fn count_outbox_events(&self, filter: &OutboxEventFilter) -> Result<i64> {
        self.outbox.count(&self.pool, filter).await
    }
}

/// A batch of audit outbox rows claimed for relaying, holding the open
/// transaction that locks them via `FOR UPDATE SKIP LOCKED`.
///
/// Dropping the claim without calling [`OutboxClaim::commit_published`] rolls the
/// transaction back and releases the rows, so a later attempt — this node or
/// another — can re-claim them. That is exactly the desired behaviour when the
/// broker publish fails: nothing is marked published, nothing is lost.
#[cfg(feature = "postgres")]
pub struct OutboxClaim {
    tx: crate::backend::Tx<'static>,
    rows: Vec<crate::ent::OutboxEventRow>,
}

#[cfg(feature = "postgres")]
impl OutboxClaim {
    /// The claimed rows: initial publication orders by `seq`; republication by
    /// effective deadline, then `seq`.
    pub fn rows(&self) -> &[crate::ent::OutboxEventRow] {
        &self.rows
    }

    /// Whether no rows were available to claim.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Mark every claimed row as published and commit the transaction. Call this
    /// only once the rows have been durably handed to the broker.
    pub async fn commit_published(mut self) -> Result<()> {
        let seqs: Vec<i64> = self.rows.iter().map(|row| row.seq).collect();
        OutboxRepository::new()
            .mark_published(&mut self.tx, &seqs)
            .await?;
        self.tx.commit().await?;
        Ok(())
    }

    /// Commit only after every claimed payload has been sent unchanged.
    pub async fn commit_with_acknowledgements(
        mut self,
        policy: &crate::ent::OutboxPublishPolicy,
    ) -> Result<()> {
        OutboxRepository::new()
            .mark_published_with_acknowledgements(&mut self.tx, &self.rows, policy)
            .await?;
        self.tx.commit().await?;
        Ok(())
    }
}

#[cfg(feature = "postgres")]
impl Service {
    /// Subtract a safety margin from the stream boundary before supplying
    /// `published_before`: publication timestamps precede their Redis stream IDs.
    pub async fn claim_outbox_republish(
        &self,
        limit: i64,
        policy: &crate::ent::OutboxPublishPolicy,
        published_before: Option<crate::Timestamp>,
    ) -> Result<OutboxClaim> {
        let mut tx = self.pool.begin().await?;
        let rows = self
            .outbox
            .claim_republish(&mut tx, limit, policy, published_before)
            .await?;
        Ok(OutboxClaim { tx, rows })
    }

    /// Claim up to `limit` unpublished audit outbox rows for relaying.
    ///
    /// The returned [`OutboxClaim`] owns an open transaction that locks the rows;
    /// ship them to the broker, then call [`OutboxClaim::commit_published`], or
    /// drop the claim to release them.
    pub async fn claim_unpublished_outbox_events(&self, limit: i64) -> Result<OutboxClaim> {
        let mut tx = self.pool.begin().await?;
        let rows = self.outbox.claim_unpublished(&mut tx, limit).await?;
        Ok(OutboxClaim { tx, rows })
    }
}

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
pub use postgres::{ensure_database, init_with_options};

fn pool_max_connections() -> Result<u32> {
    match std::env::var("DB_POOL_MAX") {
        Ok(value) => value
            .parse::<std::num::NonZeroU32>()
            .map(std::num::NonZeroU32::get)
            .context("DB_POOL_MAX must be an integer >= 1"),
        Err(std::env::VarError::NotPresent) => Ok(20),
        Err(error) => Err(error).context("Cannot read DB_POOL_MAX"),
    }
}

/// Connect to a database identified by a URL without running migrations.
#[cfg(feature = "postgres")]
pub async fn init(conn: &str) -> Result<Service> {
    init_with_options(conn.parse()?).await
}

/// Connect to a SQLite database file without running migrations.
#[cfg(feature = "sqlite")]
pub async fn init_sqlite_file(path: impl AsRef<std::path::Path>) -> Result<Service> {
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(pool_max_connections()?)
        .connect_with(options)
        .await?;
    Ok(Service::new(pool))
}

#[cfg(feature = "sqlite")]
pub async fn init(conn: &str) -> Result<Service> {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(pool_max_connections()?)
        .connect(conn)
        .await?;
    Ok(Service::new(pool))
}

#[async_trait::async_trait]
impl DbStore for Service {
    async fn get_active_config_document(&self, kind: ConfigKind) -> Result<Option<ConfigDocument>> {
        self.config_document.latest(&self.pool, kind).await
    }

    async fn list_config_versions(
        &self,
        kind: ConfigKind,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<ConfigVersionSummary>> {
        self.config_document
            .list(&self.pool, kind, limit, offset)
            .await
    }

    async fn get_config_document(
        &self,
        kind: ConfigKind,
        version: i64,
    ) -> Result<Option<ConfigDocument>> {
        self.config_document.get(&self.pool, kind, version).await
    }

    async fn get_config_revisions(&self) -> Result<Vec<ConfigRevision>> {
        self.config_document.latest_revisions(&self.pool).await
    }

    async fn save_config_document(
        &self,
        kind: ConfigKind,
        content: String,
        expected_revision: Option<String>,
        source: ConfigSource,
        context: TrustedAuditContext,
    ) -> Result<ConfigSaveOutcome> {
        match source {
            ConfigSource::AdminApi => ensure_admin_control_plane(&context)?,
            ConfigSource::Seed | ConfigSource::CliImport => ensure_config_system_context(&context)?,
        }

        let mut tx = self.pool.begin().await?;
        let current = self.config_document.latest(&mut *tx, kind).await?;
        if expected_revision.as_deref()
            != current.as_ref().map(|document| document.revision.as_str())
        {
            tx.rollback().await?;
            return Ok(ConfigSaveOutcome::Conflict { current });
        }

        let revision = config_revision(&content);
        if let Some(current) = current.as_ref()
            && revision == current.revision
        {
            tx.rollback().await?;
            return Ok(ConfigSaveOutcome::Unchanged(current.clone()));
        }

        let version = match &current {
            Some(document) => document
                .version
                .checked_add(1)
                .context("configuration version overflow")?,
            None => 1,
        };
        let document = ConfigDocument {
            id: ulid::Ulid::generate().to_string(),
            kind: kind.as_str().to_string(),
            version,
            revision,
            content,
            source: source.as_str().to_string(),
            created_by: if context.actor().actor_type() == "system" {
                None
            } else {
                context.actor().id().map(str::to_string)
            },
            created_at: Timestamp::now(),
        };
        let document = match self.config_document.insert(&mut tx, &document).await {
            Ok(document) => document,
            Err(error) => {
                if matches!(error.downcast_ref::<sqlx::Error>(), Some(sqlx::Error::Database(error)) if error.is_unique_violation())
                {
                    // PostgreSQL aborts the transaction on a uniqueness violation.
                    // Read the winner only after rolling back the failed write.
                    tx.rollback().await?;
                    let current = self.config_document.latest(&self.pool, kind).await?;
                    return Ok(ConfigSaveOutcome::Conflict { current });
                }
                return Err(error);
            }
        };

        let (action, operation) = if current.is_some() {
            ("config_document.updated", AuditOperation::Update)
        } else {
            ("config_document.created", AuditOperation::Create)
        };
        let event = build_outbox_event(
            &context,
            document.created_at,
            AuditResource::new("config_document", kind.as_str()),
            action,
            operation,
            current
                .as_ref()
                .map(|document| snapshot(ConfigDocumentAuditSnapshot::from(document)))
                .transpose()?,
            Some(snapshot(ConfigDocumentAuditSnapshot::from(&document))?),
            serde_json::json!({ "source": source.as_str() }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        #[cfg(feature = "postgres")]
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(crate::CONFIG_CHANNEL)
            .bind(format!("{}:{}", kind.as_str(), document.revision))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(ConfigSaveOutcome::Saved(document))
    }

    async fn get_admin_overview_stats(&self) -> Result<AdminOverviewStats> {
        self.admin_overview.get(&self.pool).await
    }

    // ── Users ───────────────────────────────────────────────────────────────

    async fn bootstrap_instance(
        &self,
        profile: Option<Profile>,
        password_hash: Option<&str>,
        admin_client: OAuthClient,
        context: TrustedAuditContext,
    ) -> Result<InstanceBootstrapResult> {
        ensure_super_admin_bootstrap_context(&context)?;
        let mut tx = self.pool.begin().await?;

        let existing_client = self
            .oauth_client
            .get_by_client_id(&mut *tx, &admin_client.client_id)
            .await?;
        if let Some(existing) = existing_client.as_ref() {
            let mismatches = oauth_client_bootstrap_mismatches(existing, &admin_client);
            ensure!(
                mismatches.is_empty(),
                "OAuth client '{}' already exists with incompatible fields: {}",
                admin_client.client_id,
                mismatches.join(", ")
            );
        }

        let occurred_at = Timestamp::now();
        let super_admin_exists = self.super_admin.count_active(&mut *tx).await? > 0;
        let mut super_admin_created = false;

        if !super_admin_exists {
            let profile = profile
                .context("bootstrap requires --email and a password when no super admin exists")?;
            let password_hash = password_hash
                .context("bootstrap requires --email and a password when no super admin exists")?;
            ensure!(
                self.user
                    .get_by_email(&mut *tx, &profile.email)
                    .await?
                    .is_none(),
                "user with email '{}' already exists",
                profile.email
            );

            self.revoke_invitation_for_user_creation(
                &mut tx,
                &profile.email,
                &context,
                "cli_bootstrap",
            )
            .await?;
            let user = User::new(profile.email, profile.nickname)
                .given_name(profile.given_name)
                .family_name(profile.family_name)
                .picture(profile.picture)
                .phone_number(profile.phone_number)
                .attrs(profile.attrs);
            let user_id = user.id.clone();
            let record = self.user.create(&mut tx, user).await?;
            self.credential
                .create(&mut tx, &user_id, CredentialType::Password, password_hash)
                .await?;
            let super_admin = self.super_admin.create(&mut tx, &user_id).await?;

            let user_event = build_outbox_event(
                &context,
                occurred_at,
                AuditResource::new("user", &record.id),
                "user.created",
                AuditOperation::Create,
                None,
                Some(snapshot(UserAuditSnapshot::from(&record))?),
                serde_json::json!({ "source": "cli_bootstrap" }),
            )?;
            let super_admin_event = build_outbox_event(
                &context,
                occurred_at,
                AuditResource::new("super_admin", &record.id),
                "super_admin.granted",
                AuditOperation::Create,
                None,
                Some(snapshot(SuperAdminAuditSnapshot::from(&super_admin))?),
                serde_json::json!({ "source": "cli_bootstrap" }),
            )?;
            self.outbox.insert(&mut tx, &user_event).await?;
            self.outbox.insert(&mut tx, &super_admin_event).await?;
            super_admin_created = true;
        }

        let oauth_client_created = if existing_client.is_none() {
            let client = self.oauth_client.create(&mut tx, admin_client).await?;
            let event = build_outbox_event(
                &context,
                occurred_at,
                AuditResource::new("oauth_client", &client.client_id),
                "oauth_client.created",
                AuditOperation::Create,
                None,
                Some(snapshot(OAuthClientAuditSnapshot::from(&client))?),
                serde_json::json!({ "source": "cli_bootstrap" }),
            )?;
            self.outbox.insert(&mut tx, &event).await?;
            true
        } else {
            false
        };

        tx.commit().await?;
        Ok(InstanceBootstrapResult {
            super_admin_created,
            oauth_client_created,
        })
    }

    async fn create_user(
        &self,
        profile: Profile,
        credential_type: CredentialType,
        value: &str,
        membership: Option<NewOrganizationMembership>,
        context: TrustedAuditContext,
    ) -> Result<User> {
        let source = user_event_source(&context)?;
        let mut tx = self.pool.begin().await?;

        // Invitation completion also takes the invitation row before the
        // organization and user rows.
        self.revoke_invitation_for_user_creation(&mut tx, &profile.email, &context, source)
            .await?;

        if let Some(membership) = &membership {
            self.organization
                .get_by_id_for_update(&mut tx, &membership.organization_id)
                .await?
                .context("initial membership organization not found")?;
        }

        let user = User::new(profile.email, profile.nickname)
            .given_name(profile.given_name)
            .family_name(profile.family_name)
            .picture(profile.picture)
            .phone_number(profile.phone_number)
            .attrs(profile.attrs);

        let user_id = user.id.clone();
        let record = self.user.create(&mut tx, user).await?;
        self.credential
            .create(&mut tx, &user_id, credential_type, value)
            .await?;

        if let Some(membership) = &membership {
            self.organization
                .add_user(
                    &mut tx,
                    &user_id,
                    &membership.organization_id,
                    &membership.role,
                )
                .await?;
        }

        let operation_id = membership.as_ref().map(|_| AuditId::new());
        let metadata = match &membership {
            Some(membership) => serde_json::json!({
                "source": source,
                "organization_id": membership.organization_id,
            }),
            None => serde_json::json!({ "source": source }),
        };
        let event = build_outbox_event_for_operation(
            &context,
            Timestamp::now(),
            AuditResource::new("user", &record.id),
            "user.created",
            AuditOperation::Create,
            None,
            Some(snapshot(UserAuditSnapshot::from(&record))?),
            metadata,
            operation_id.as_ref(),
        )?;
        self.outbox.insert(&mut tx, &event).await?;

        if let Some(membership) = &membership {
            let membership_event = build_outbox_event_for_operation(
                &context,
                Timestamp::now(),
                AuditResource::new(
                    "organization_membership",
                    format!("{}:{user_id}", membership.organization_id),
                ),
                "organization.member_added",
                AuditOperation::Create,
                None,
                Some(snapshot(OrganizationMembershipAuditSnapshot {
                    organization_id: &membership.organization_id,
                    user_id: &record.id,
                    role: &membership.role,
                })?),
                serde_json::json!({ "source": source }),
                operation_id.as_ref(),
            )?;
            self.outbox.insert(&mut tx, &membership_event).await?;
        }

        tx.commit().await?;
        Ok(record)
    }

    async fn create_super_admin_user(
        &self,
        profile: Profile,
        credential_type: CredentialType,
        value: &str,
        context: TrustedAuditContext,
    ) -> Result<User> {
        ensure_super_admin_bootstrap_context(&context)?;
        let mut tx = self.pool.begin().await?;

        self.revoke_invitation_for_user_creation(
            &mut tx,
            &profile.email,
            &context,
            "cli_bootstrap",
        )
        .await?;
        let user = User::new(profile.email, profile.nickname)
            .given_name(profile.given_name)
            .family_name(profile.family_name)
            .picture(profile.picture)
            .phone_number(profile.phone_number)
            .attrs(profile.attrs);

        let user_id = user.id.clone();
        let record = self.user.create(&mut tx, user).await?;
        self.credential
            .create(&mut tx, &user_id, credential_type, value)
            .await?;
        let super_admin = self.super_admin.create(&mut tx, &user_id).await?;
        let occurred_at = Timestamp::now();
        let user_event = build_outbox_event(
            &context,
            occurred_at,
            AuditResource::new("user", &record.id),
            "user.created",
            AuditOperation::Create,
            None,
            Some(snapshot(UserAuditSnapshot::from(&record))?),
            serde_json::json!({ "source": "cli_bootstrap" }),
        )?;
        let super_admin_event = build_outbox_event(
            &context,
            occurred_at,
            AuditResource::new("super_admin", &record.id),
            "super_admin.granted",
            AuditOperation::Create,
            None,
            Some(snapshot(SuperAdminAuditSnapshot::from(&super_admin))?),
            serde_json::json!({ "source": "cli_bootstrap" }),
        )?;
        self.outbox.insert(&mut tx, &user_event).await?;
        self.outbox.insert(&mut tx, &super_admin_event).await?;
        tx.commit().await?;
        Ok(record)
    }

    async fn get_user_by_email(&self, email: &str) -> Result<Option<User>> {
        self.user.get_by_email(&self.pool, email).await
    }

    async fn get_user_by_nickname(&self, nickname: &str) -> Result<Option<User>> {
        self.user.get_by_nickname(&self.pool, nickname).await
    }

    async fn get_user_by_login(&self, identifier: &str) -> Result<Option<User>> {
        if identifier.contains('@') {
            self.get_user_by_email(identifier).await
        } else {
            self.get_user_by_nickname(identifier).await
        }
    }

    async fn get_user_by_id(&self, id: &str) -> Result<Option<User>> {
        self.user.get_by_id(&self.pool, id).await
    }

    async fn count_users(&self) -> Result<i64> {
        self.user.count(&self.pool).await
    }

    async fn get_super_admin_users(&self) -> Result<Vec<User>> {
        self.super_admin.get_active_users(&self.pool).await
    }

    async fn get_super_admin_by_user_id(&self, user_id: &str) -> Result<Option<SuperAdmin>> {
        self.super_admin.get_by_user_id(&self.pool, user_id).await
    }

    async fn super_admin_exists(&self) -> Result<bool> {
        Ok(self.super_admin.count_active(&self.pool).await? > 0)
    }

    async fn update_user(&self, user: User, context: TrustedAuditContext) -> Result<User> {
        let source = user_event_source(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .user
            .get_by_id_for_update(&mut tx, &user.id)
            .await?
            .context("cannot audit update for a missing user")?;
        let mut user = user;
        // A nickname that mirrored the old address follows the new one, so an
        // email change never leaves the account holding a foreign address.
        if before.nickname == before.email
            && canonical_nickname(&user.nickname) == before.nickname
            && canonical_email(&user.email) != before.email
        {
            user.nickname = canonical_email(&user.email);
        }
        let updated_user = self.user.update(&mut tx, user).await?;
        let changed_fields = user_changed_fields(&before, &updated_user);
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("user", &updated_user.id),
            "user.updated",
            AuditOperation::Update,
            Some(snapshot(UserAuditSnapshot::from(&before))?),
            Some(snapshot(UserAuditSnapshot::from(&updated_user))?),
            serde_json::json!({
                "source": source,
                "changed_fields": changed_fields,
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(updated_user)
    }

    async fn update_user_locale(
        &self,
        user_id: &str,
        locale: &str,
        context: TrustedAuditContext,
    ) -> Result<User> {
        ensure!(
            context.actor().actor_type() == "user"
                && context.actor().id() == Some(user_id)
                && matches!(context.boundary().scope(), AuditScopeSelector::Application),
            "locale update requires the same user in application scope"
        );
        let mut tx = self.pool.begin().await?;
        let before = self
            .user
            .get_by_id_for_update(&mut tx, user_id)
            .await?
            .context("cannot update locale for a missing user")?;
        let previous_locale = before.attrs.get("locale").and_then(JsonValue::as_str);
        if previous_locale == Some(locale) {
            tx.commit().await?;
            return Ok(before);
        }

        // Merge into the locked current row, never into an earlier HTTP read.
        let mut attrs = before.attrs.as_object().cloned().unwrap_or_default();
        attrs.insert("locale".to_string(), JsonValue::String(locale.to_string()));
        let updated = self
            .user
            .update_attrs(&mut tx, user_id, &JsonValue::Object(attrs))
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("user", user_id),
            "user.updated",
            AuditOperation::Update,
            Some(serde_json::json!({ "locale": previous_locale })),
            Some(serde_json::json!({ "locale": locale })),
            serde_json::json!({ "source": "account", "changed_fields": ["attrs.locale"] }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(updated)
    }

    async fn delete_user(&self, id: &str, context: TrustedAuditContext) -> Result<Vec<String>> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .user
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("cannot audit deletion of a missing user")?;
        // Revoke before the delete: the cascade only removes the ownership
        // link rows, so unrevoked api_keys rows would keep authenticating.
        let revoked_key_hashes = self.api_key.revoke_by_user(&mut tx, id).await?;
        self.user.delete(&mut tx, id).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("user", id),
            "user.deleted",
            AuditOperation::Delete,
            Some(snapshot(UserAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({
                "source": "admin_api",
                "revoked_api_key_count": revoked_key_hashes.len(),
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        cleanup::enqueue(
            &mut tx,
            "user",
            id,
            StoreCleanupAction::ApiKeys {
                hashes: revoked_key_hashes.clone(),
            },
        )
        .await?;
        cleanup::enqueue(
            &mut tx,
            "user",
            id,
            StoreCleanupAction::UserSessions { user_id: id.into() },
        )
        .await?;
        tx.commit().await?;
        Ok(revoked_key_hashes)
    }

    async fn change_password(
        &self,
        user_id: &str,
        new_password: &str,
        context: TrustedAuditContext,
    ) -> Result<Credential> {
        ensure_password_change_context(&context)?;
        let mut tx = self.pool.begin().await?;
        // Keep the replaced hash so the `not recently used` password policy
        // can check against it; committed atomically with the change.
        if let Some(previous) = self
            .credential
            .get_by_user_id(&mut *tx, user_id, CredentialType::Password)
            .await?
        {
            self.credential
                .insert_history(&mut tx, user_id, &previous.value)
                .await?;
            self.credential
                .prune_history(&mut tx, user_id, crate::repo::CREDENTIAL_HISTORY_KEEP)
                .await?;
        }
        let credential = self
            .credential
            .change_password(&mut tx, user_id, new_password)
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("credential", user_id),
            "credential.password_changed",
            AuditOperation::Update,
            None,
            None,
            serde_json::json!({
                "source": "password_reset",
                "credential_type": "password",
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        cleanup::enqueue(
            &mut tx,
            "user",
            user_id,
            StoreCleanupAction::UserSessions {
                user_id: user_id.into(),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(credential)
    }

    async fn get_credential(
        &self,
        user_id: &str,
        credential_type: CredentialType,
    ) -> Result<Option<Credential>> {
        self.credential
            .get_by_user_id(&self.pool, user_id, credential_type)
            .await
    }

    async fn get_credential_history(&self, user_id: &str, limit: i64) -> Result<Vec<String>> {
        self.credential
            .get_history(&self.pool, user_id, limit)
            .await
    }

    async fn rehash_credential(
        &self,
        user_id: &str,
        old_value: &str,
        new_value: &str,
        context: TrustedAuditContext,
    ) -> Result<bool> {
        ensure_credential_rehash_context(&context)?;
        let mut tx = self.pool.begin().await?;
        let updated = self
            .credential
            .rehash_value(&mut tx, user_id, old_value, new_value)
            .await?;
        if updated {
            let event = build_outbox_event(
                &context,
                Timestamp::now(),
                AuditResource::new("credential", user_id),
                "credential.rehashed",
                AuditOperation::Update,
                None,
                None,
                serde_json::json!({
                    "credential_type": "password",
                    "trigger": "login",
                }),
            )?;
            self.outbox.insert(&mut tx, &event).await?;
        }
        tx.commit().await?;
        Ok(updated)
    }

    // ── OAuth Clients ──────────────────────────────────────────────────────

    async fn create_oauth_client(
        &self,
        client: OAuthClient,
        context: TrustedAuditContext,
        requires_super_admin: for<'a> fn(&'a JsonValue) -> bool,
    ) -> Result<OAuthClient> {
        ensure_admin_control_plane(&context)?;
        ensure_oauth_client_mutation_allowed(&context, &client.attrs, requires_super_admin)?;
        let mut tx = self.pool.begin().await?;
        let client = self.oauth_client.create(&mut tx, client).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("oauth_client", &client.client_id),
            "oauth_client.created",
            AuditOperation::Create,
            None,
            Some(snapshot(OAuthClientAuditSnapshot::from(&client))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(client)
    }

    async fn get_oauth_client_by_client_id(&self, client_id: &str) -> Result<Option<OAuthClient>> {
        self.oauth_client
            .get_by_client_id(&self.pool, client_id)
            .await
    }

    async fn count_oauth_clients(&self) -> Result<i64> {
        self.oauth_client.count(&self.pool).await
    }

    async fn update_oauth_client(
        &self,
        client: OAuthClient,
        context: TrustedAuditContext,
        requires_super_admin: for<'a> fn(&'a JsonValue) -> bool,
    ) -> Result<OAuthClient> {
        ensure_admin_control_plane(&context)?;
        ensure_oauth_client_mutation_allowed(&context, &client.attrs, requires_super_admin)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .oauth_client
            .get_by_client_id_for_update(&mut tx, &client.client_id)
            .await?
            .context("OAuth client not found")?;
        ensure_oauth_client_mutation_allowed(&context, &before.attrs, requires_super_admin)?;
        let client = self.oauth_client.update(&mut tx, client).await?;
        let changed_fields = oauth_client_changed_fields(&before, &client);
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("oauth_client", &client.client_id),
            "oauth_client.updated",
            AuditOperation::Update,
            Some(snapshot(OAuthClientAuditSnapshot::from(&before))?),
            Some(snapshot(OAuthClientAuditSnapshot::from(&client))?),
            serde_json::json!({
                "changed_fields": changed_fields,
                "source": "admin_api",
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(client)
    }

    async fn update_oauth_client_secret_hash(
        &self,
        client_id: &str,
        client_secret_hash: Option<&str>,
        context: TrustedAuditContext,
        requires_super_admin: for<'a> fn(&'a JsonValue) -> bool,
    ) -> Result<OAuthClient> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .oauth_client
            .get_by_client_id_for_update(&mut tx, client_id)
            .await?
            .context("OAuth client not found")?;
        ensure_oauth_client_mutation_allowed(&context, &before.attrs, requires_super_admin)?;
        let client = self
            .oauth_client
            .update_secret_hash(&mut tx, client_id, client_secret_hash)
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("oauth_client", &client.client_id),
            "oauth_client.secret_rotated",
            AuditOperation::Update,
            None,
            None,
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(client)
    }

    async fn set_oauth_client_enabled(
        &self,
        client_id: &str,
        enabled: bool,
        context: TrustedAuditContext,
        requires_super_admin: for<'a> fn(&'a JsonValue) -> bool,
    ) -> Result<OAuthClient> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .oauth_client
            .get_by_client_id_for_update(&mut tx, client_id)
            .await?
            .context("OAuth client not found")?;
        ensure_oauth_client_mutation_allowed(&context, &before.attrs, requires_super_admin)?;
        let client = self
            .oauth_client
            .set_enabled(&mut tx, client_id, enabled)
            .await?;
        let action = if enabled {
            "oauth_client.enabled"
        } else {
            "oauth_client.disabled"
        };
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("oauth_client", &client.client_id),
            action,
            AuditOperation::Update,
            Some(snapshot(OAuthClientAuditSnapshot::from(&before))?),
            Some(snapshot(OAuthClientAuditSnapshot::from(&client))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(client)
    }

    async fn delete_oauth_client(
        &self,
        client_id: &str,
        context: TrustedAuditContext,
        requires_super_admin: for<'a> fn(&'a JsonValue) -> bool,
    ) -> Result<()> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .oauth_client
            .get_by_client_id_for_update(&mut tx, client_id)
            .await?
            .context("OAuth client not found")?;
        ensure_oauth_client_mutation_allowed(&context, &before.attrs, requires_super_admin)?;
        self.oauth_client
            .delete_by_client_id(&mut tx, client_id)
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("oauth_client", client_id),
            "oauth_client.deleted",
            AuditOperation::Delete,
            Some(snapshot(OAuthClientAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(())
    }

    // ── OAuth Consents ─────────────────────────────────────────────────────

    async fn upsert_oauth_consent(
        &self,
        consent: NewOAuthConsent,
        context: TrustedAuditContext,
    ) -> Result<OAuthConsent> {
        ensure_consent_owner_context(&context, &consent.user_id)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .oauth_consent
            .get_active_for_user_client(
                &mut *tx,
                &consent.user_id,
                &consent.client_id,
                Timestamp::now(),
            )
            .await?;
        let consent = self.oauth_consent.upsert(&mut tx, consent).await?;
        // A grant on top of an active consent (e.g. more scopes) is an update.
        let (action, operation) = if before.is_some() {
            ("oauth_consent.updated", AuditOperation::Update)
        } else {
            ("oauth_consent.granted", AuditOperation::Create)
        };
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("oauth_consent", &consent.id),
            action,
            operation,
            before
                .as_ref()
                .map(|before| snapshot(OAuthConsentAuditSnapshot::from(before)))
                .transpose()?,
            Some(snapshot(OAuthConsentAuditSnapshot::from(&consent))?),
            serde_json::json!({ "source": "consent_prompt" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(consent)
    }

    async fn get_active_oauth_consent(
        &self,
        user_id: &str,
        client_id: &str,
    ) -> Result<Option<OAuthConsent>> {
        self.oauth_consent
            .get_active_for_user_client(&self.pool, user_id, client_id, Timestamp::now())
            .await
    }

    async fn list_active_oauth_consents(&self, user_id: &str) -> Result<Vec<OAuthConsent>> {
        self.oauth_consent
            .list_active_for_user(&self.pool, user_id, Timestamp::now())
            .await
    }

    async fn revoke_oauth_consent(
        &self,
        user_id: &str,
        client_id: &str,
        context: TrustedAuditContext,
    ) -> Result<Option<OAuthConsent>> {
        ensure_consent_owner_context(&context, user_id)?;
        let mut tx = self.pool.begin().await?;
        let Some(before) = self
            .oauth_consent
            .get_active_for_user_client(&mut *tx, user_id, client_id, Timestamp::now())
            .await?
        else {
            return Ok(None);
        };
        self.oauth_consent
            .revoke_for_user_client(&mut tx, user_id, client_id)
            .await?;
        let mut after = before.clone();
        after.revoked_at = Some(Timestamp::now());
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("oauth_consent", &before.id),
            "oauth_consent.revoked",
            AuditOperation::Update,
            Some(snapshot(OAuthConsentAuditSnapshot::from(&before))?),
            Some(snapshot(OAuthConsentAuditSnapshot::from(&after))?),
            serde_json::json!({ "source": "account_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(Some(after))
    }

    // ── API Keys ────────────────────────────────────────────────────────────

    async fn create_api_key(
        &self,
        key_hash: &str,
        label: &str,
        attrs: Option<JsonValue>,
    ) -> Result<ApiKey> {
        let mut tx = self.pool.begin().await?;
        let api_key = self.api_key.create(&mut tx, key_hash, label, attrs).await?;
        tx.commit().await?;
        Ok(api_key)
    }

    async fn create_user_api_key(
        &self,
        user_id: &str,
        key_hash: &str,
        label: &str,
        attrs: Option<JsonValue>,
        org_id: Option<&str>,
        context: TrustedAuditContext,
    ) -> Result<ApiKey> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let api_key = self.api_key.create(&mut tx, key_hash, label, attrs).await?;
        self.api_key
            .link_to_user(&mut tx, &api_key.id, user_id, org_id)
            .await?;
        let record = self
            .api_key
            .get_audit_by_id_for_update(&mut tx, &api_key.id)
            .await?
            .context("created API key owner binding not found")?;
        ensure_api_key_owner(&record)?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("api_key", &api_key.id),
            "api_key.created",
            AuditOperation::Create,
            None,
            Some(snapshot(ApiKeyAuditSnapshot::from(&record))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(api_key)
    }

    async fn create_service_account_api_key(
        &self,
        service_account_id: &str,
        key_hash: &str,
        label: &str,
        attrs: Option<JsonValue>,
        context: TrustedAuditContext,
    ) -> Result<ApiKey> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let api_key = self.api_key.create(&mut tx, key_hash, label, attrs).await?;
        self.api_key
            .link_to_service_account(&mut tx, &api_key.id, service_account_id)
            .await?;
        let record = self
            .api_key
            .get_audit_by_id_for_update(&mut tx, &api_key.id)
            .await?
            .context("created API key owner binding not found")?;
        ensure_api_key_owner(&record)?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("api_key", &api_key.id),
            "api_key.created",
            AuditOperation::Create,
            None,
            Some(snapshot(ApiKeyAuditSnapshot::from(&record))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(api_key)
    }

    async fn get_api_key_by_hash(&self, key_hash: &str) -> Result<Option<ApiKey>> {
        self.api_key.get_by_hash(&self.pool, key_hash).await
    }

    async fn get_api_key_auth_by_hash(&self, key_hash: &str) -> Result<Option<ApiKeyAuth>> {
        self.api_key.get_auth_by_hash(&self.pool, key_hash).await
    }

    async fn get_api_key_user_id(&self, id: &str) -> Result<Option<String>> {
        self.api_key.get_user_id(&self.pool, id).await
    }

    async fn get_api_key_by_id(&self, id: &str) -> Result<Option<ApiKey>> {
        self.api_key.get_by_id(&self.pool, id).await
    }

    async fn get_api_keys_by_user_id(&self, user_id: &str) -> Result<Vec<ApiKey>> {
        self.api_key.get_by_user_id(&self.pool, user_id).await
    }

    async fn get_api_keys_by_service_account_id(
        &self,
        service_account_id: &str,
    ) -> Result<Vec<ApiKey>> {
        self.api_key
            .get_by_service_account_id(&self.pool, service_account_id)
            .await
    }

    async fn count_api_keys(&self) -> Result<i64> {
        self.api_key.count(&self.pool).await
    }

    async fn update_api_key(
        &self,
        api_key: ApiKey,
        context: TrustedAuditContext,
    ) -> Result<ApiKey> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .api_key
            .get_audit_by_id_for_update(&mut tx, &api_key.id)
            .await?
            .context("API key owner binding not found")?;
        ensure_api_key_owner(&before)?;
        let updated = self.api_key.update(&mut tx, api_key).await?;
        let after = self
            .api_key
            .get_audit_by_id_for_update(&mut tx, &updated.id)
            .await?
            .context("updated API key owner binding not found")?;
        ensure_api_key_owner(&after)?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("api_key", &updated.id),
            "api_key.updated",
            AuditOperation::Update,
            Some(snapshot(ApiKeyAuditSnapshot::from(&before))?),
            Some(snapshot(ApiKeyAuditSnapshot::from(&after))?),
            serde_json::json!({
                "changed_fields": ["attrs"],
                "source": "admin_api",
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(updated)
    }

    async fn revoke_api_key(&self, id: &str, context: TrustedAuditContext) -> Result<()> {
        let source = api_key_event_source(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .api_key
            .get_audit_by_id_for_update(&mut tx, id)
            .await?
            .context("API key owner binding not found")?;
        ensure_api_key_owner(&before)?;
        ensure_api_key_scope(&context, &before, source)?;
        if before.api_key.revoked {
            tx.commit().await?;
            return Ok(());
        }
        self.api_key.revoke_by_id(&mut tx, id).await?;
        let after = self
            .api_key
            .get_audit_by_id_for_update(&mut tx, id)
            .await?
            .context("revoked API key owner binding not found")?;
        ensure_api_key_owner(&after)?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("api_key", id),
            "api_key.revoked",
            AuditOperation::Update,
            Some(snapshot(ApiKeyAuditSnapshot::from(&before))?),
            Some(snapshot(ApiKeyAuditSnapshot::from(&after))?),
            serde_json::json!({ "source": source }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        cleanup::enqueue(
            &mut tx,
            "api_key",
            id,
            StoreCleanupAction::ApiKeys {
                hashes: vec![before.api_key.key_hash.clone()],
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn delete_api_key(&self, id: &str, context: TrustedAuditContext) -> Result<()> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .api_key
            .get_audit_by_id_for_update(&mut tx, id)
            .await?
            .context("API key owner binding not found")?;
        ensure_api_key_owner(&before)?;
        self.api_key.delete_by_id(&mut tx, id).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("api_key", id),
            "api_key.deleted",
            AuditOperation::Delete,
            Some(snapshot(ApiKeyAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        cleanup::enqueue(
            &mut tx,
            "api_key",
            id,
            StoreCleanupAction::ApiKeys {
                hashes: vec![before.api_key.key_hash.clone()],
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    // ── Admin Keys ──────────────────────────────────────────────────────────

    async fn create_admin_key(
        &self,
        key_hash: &str,
        label: Option<String>,
        permissions: Vec<String>,
        allowed_listeners: Option<Vec<String>>,
        context: TrustedAuditContext,
    ) -> Result<AdminKey> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let admin_key = self
            .admin_key
            .create(&mut tx, key_hash, label, permissions, allowed_listeners)
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("admin_key", &admin_key.id),
            "admin_key.created",
            AuditOperation::Create,
            None,
            Some(snapshot(AdminKeyAuditSnapshot::from(&admin_key))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(admin_key)
    }

    async fn get_admin_key_by_hash(&self, key_hash: &str) -> Result<Option<AdminKey>> {
        self.admin_key.get_by_hash(&self.pool, key_hash).await
    }

    async fn get_admin_key_by_id(&self, id: &str) -> Result<Option<AdminKey>> {
        self.admin_key.get_by_id(&self.pool, id).await
    }

    async fn get_all_admin_keys(&self, limit: i64, offset: i64) -> Result<Vec<AdminKey>> {
        self.admin_key.get_all(&self.pool, limit, offset).await
    }

    async fn count_admin_keys(&self) -> Result<i64> {
        self.admin_key.count(&self.pool).await
    }

    async fn update_admin_key(
        &self,
        admin_key: AdminKey,
        context: TrustedAuditContext,
    ) -> Result<AdminKey> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .admin_key
            .get_by_id_for_update(&mut tx, &admin_key.id)
            .await?
            .context("admin key not found")?;
        let updated = self.admin_key.update(&mut tx, admin_key).await?;
        let mut changed_fields = Vec::new();
        if before.permissions != updated.permissions {
            changed_fields.push("permissions");
        }
        if before.allowed_listeners != updated.allowed_listeners {
            changed_fields.push("allowed_listeners");
        }
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("admin_key", &updated.id),
            "admin_key.updated",
            AuditOperation::Update,
            Some(snapshot(AdminKeyAuditSnapshot::from(&before))?),
            Some(snapshot(AdminKeyAuditSnapshot::from(&updated))?),
            serde_json::json!({
                "changed_fields": changed_fields,
                "source": "admin_api",
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(updated)
    }

    async fn revoke_admin_key(&self, id: &str, context: TrustedAuditContext) -> Result<()> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .admin_key
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("admin key not found")?;
        if before.revoked {
            tx.commit().await?;
            return Ok(());
        }
        self.admin_key.revoke_by_id(&mut tx, id).await?;
        let after = self
            .admin_key
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("revoked admin key not found")?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("admin_key", id),
            "admin_key.revoked",
            AuditOperation::Update,
            Some(snapshot(AdminKeyAuditSnapshot::from(&before))?),
            Some(snapshot(AdminKeyAuditSnapshot::from(&after))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn delete_admin_key(&self, id: &str, context: TrustedAuditContext) -> Result<()> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .admin_key
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("admin key not found")?;
        self.admin_key.delete_by_id(&mut tx, id).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("admin_key", id),
            "admin_key.deleted",
            AuditOperation::Delete,
            Some(snapshot(AdminKeyAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(())
    }

    // ── Service Accounts ────────────────────────────────────────────────────

    async fn create_service_account(
        &self,
        name: &str,
        description: Option<&str>,
        org_id: Option<&str>,
        attrs: Option<&serde_json::Value>,
        context: TrustedAuditContext,
    ) -> Result<ServiceAccount> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let sa = self
            .service_account
            .create(&mut tx, name, description, org_id, attrs)
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("service_account", &sa.id),
            "service_account.created",
            AuditOperation::Create,
            None,
            Some(snapshot(ServiceAccountAuditSnapshot::from(&sa))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(sa)
    }

    async fn get_service_account_by_id(&self, id: &str) -> Result<Option<ServiceAccount>> {
        self.service_account.get_by_id(&self.pool, id).await
    }

    async fn count_service_accounts(&self) -> Result<i64> {
        self.service_account.count(&self.pool).await
    }

    async fn update_service_account(
        &self,
        id: &str,
        name: &str,
        description: Option<&str>,
        attrs: Option<&serde_json::Value>,
        context: TrustedAuditContext,
    ) -> Result<ServiceAccount> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .service_account
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("service account not found")?;
        let attrs = attrs.unwrap_or(&before.attrs);
        let sa = self
            .service_account
            .update(
                &mut tx,
                id,
                name,
                description,
                before.org_id.as_deref(),
                attrs,
            )
            .await?;
        let changed_fields = service_account_changed_fields(&before, &sa);
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("service_account", &sa.id),
            "service_account.updated",
            AuditOperation::Update,
            Some(snapshot(ServiceAccountAuditSnapshot::from(&before))?),
            Some(snapshot(ServiceAccountAuditSnapshot::from(&sa))?),
            serde_json::json!({
                "changed_fields": changed_fields,
                "source": "admin_api",
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(sa)
    }

    async fn delete_service_account(
        &self,
        id: &str,
        context: TrustedAuditContext,
    ) -> Result<Vec<String>> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .service_account
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("service account not found")?;
        let revoked_key_hashes = self.api_key.revoke_by_service_account(&mut tx, id).await?;
        self.service_account.delete(&mut tx, id).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("service_account", id),
            "service_account.deleted",
            AuditOperation::Delete,
            Some(snapshot(ServiceAccountAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({
                "revoked_api_key_count": revoked_key_hashes.len(),
                "source": "admin_api",
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        cleanup::enqueue(
            &mut tx,
            "service_account",
            id,
            StoreCleanupAction::ApiKeys {
                hashes: revoked_key_hashes.clone(),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(revoked_key_hashes)
    }

    // ── Organizations ───────────────────────────────────────────────────────

    async fn create_organization(
        &self,
        name: &str,
        description: Option<&str>,
        attrs: Option<&serde_json::Value>,
        context: TrustedAuditContext,
    ) -> Result<Organization> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let org = self
            .organization
            .create(&mut tx, name, description, attrs)
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("organization", &org.id),
            "organization.created",
            AuditOperation::Create,
            None,
            Some(snapshot(OrganizationAuditSnapshot::from(&org))?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(org)
    }

    async fn get_organization_by_id(&self, id: &str) -> Result<Option<Organization>> {
        self.organization.get_by_id(&self.pool, id).await
    }

    async fn count_organizations(&self) -> Result<i64> {
        self.organization.count(&self.pool).await
    }

    async fn update_organization(
        &self,
        id: &str,
        name: &str,
        description: Option<&str>,
        attrs: Option<&serde_json::Value>,
        context: TrustedAuditContext,
    ) -> Result<Organization> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .organization
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("cannot audit update for a missing organization")?;
        let org = self
            .organization
            .update(&mut tx, id, name, description, attrs)
            .await?;
        let changed_fields = organization_changed_fields(&before, &org);
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("organization", &org.id),
            "organization.updated",
            AuditOperation::Update,
            Some(snapshot(OrganizationAuditSnapshot::from(&before))?),
            Some(snapshot(OrganizationAuditSnapshot::from(&org))?),
            serde_json::json!({
                "source": "admin_api",
                "changed_fields": changed_fields,
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(org)
    }

    async fn delete_organization(
        &self,
        id: &str,
        context: TrustedAuditContext,
    ) -> Result<Vec<String>> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .organization
            .get_by_id_for_update(&mut tx, id)
            .await?
            .context("cannot audit deletion of a missing organization")?;
        // Keys acting in the org are revoked, not left to degrade org-less:
        // user keys bound to the org and keys of its (cascading) service
        // accounts.
        let revoked_key_hashes = self.api_key.revoke_by_org(&mut tx, id).await?;
        let members: Vec<String> =
            sqlx::query_scalar("SELECT user_id FROM user_organizations WHERE org_id = $1")
                .bind(id)
                .fetch_all(&mut *tx)
                .await?;
        self.organization.delete(&mut tx, id).await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("organization", id),
            "organization.deleted",
            AuditOperation::Delete,
            Some(snapshot(OrganizationAuditSnapshot::from(&before))?),
            None,
            serde_json::json!({
                "source": "admin_api",
                "revoked_api_key_count": revoked_key_hashes.len(),
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        cleanup::enqueue(
            &mut tx,
            "organization",
            id,
            StoreCleanupAction::ApiKeys {
                hashes: revoked_key_hashes.clone(),
            },
        )
        .await?;
        for user_id in members {
            cleanup::enqueue(
                &mut tx,
                "organization",
                id,
                StoreCleanupAction::OrganizationSessions {
                    user_id,
                    org_id: id.into(),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(revoked_key_hashes)
    }

    async fn add_user_to_organization(
        &self,
        user_id: &str,
        org_id: &str,
        role: &str,
        mutation: OrganizationMembershipMutation,
        context: TrustedAuditContext,
    ) -> Result<()> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        self.user
            .get_by_id_for_update(&mut tx, user_id)
            .await?
            .context("cannot change a membership for a missing user")?;
        self.organization
            .get_by_id_for_update(&mut tx, org_id)
            .await?
            .context("cannot change a membership for a missing organization")?;
        let before = self
            .organization
            .get_membership_for_update(&mut tx, user_id, org_id)
            .await?;
        ensure!(
            matches!(
                (mutation, before.is_some()),
                (OrganizationMembershipMutation::Create, false)
                    | (OrganizationMembershipMutation::Update, true)
            ),
            "organization membership changed while authorizing the mutation"
        );
        self.organization
            .add_user(&mut tx, user_id, org_id, role)
            .await?;
        let after = self
            .organization
            .get_membership(&mut *tx, user_id, org_id)
            .await?
            .context("membership is missing after accepted upsert")?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("organization_membership", format!("{org_id}:{user_id}")),
            "organization.member_added",
            AuditOperation::Create,
            None,
            Some(snapshot(OrganizationMembershipAuditSnapshot {
                organization_id: org_id,
                user_id,
                role: &after.role,
            })?),
            serde_json::json!({ "source": "admin_api" }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn remove_user_from_organization(
        &self,
        user_id: &str,
        org_id: &str,
        context: TrustedAuditContext,
    ) -> Result<Vec<String>> {
        ensure_admin_control_plane(&context)?;
        let mut tx = self.pool.begin().await?;
        let before = self
            .organization
            .get_membership_for_update(&mut tx, user_id, org_id)
            .await?
            .context("cannot audit removal of a missing organization membership")?;
        // Org-bound keys are revoked, not unbound: unbinding would silently
        // turn them into working org-less credentials.
        let revoked_key_hashes = self
            .api_key
            .revoke_by_user_and_org(&mut tx, user_id, org_id)
            .await?;
        self.organization
            .remove_user(&mut tx, user_id, org_id)
            .await?;
        let event = build_outbox_event(
            &context,
            Timestamp::now(),
            AuditResource::new("organization_membership", format!("{org_id}:{user_id}")),
            "organization.member_removed",
            AuditOperation::Delete,
            Some(snapshot(OrganizationMembershipAuditSnapshot {
                organization_id: org_id,
                user_id,
                role: &before.role,
            })?),
            None,
            serde_json::json!({
                "source": "admin_api",
                "revoked_api_key_count": revoked_key_hashes.len(),
            }),
        )?;
        self.outbox.insert(&mut tx, &event).await?;
        cleanup::enqueue(
            &mut tx,
            "membership",
            &format!("{org_id}:{user_id}"),
            StoreCleanupAction::ApiKeys {
                hashes: revoked_key_hashes.clone(),
            },
        )
        .await?;
        cleanup::enqueue(
            &mut tx,
            "membership",
            &format!("{org_id}:{user_id}"),
            StoreCleanupAction::OrganizationSessions {
                user_id: user_id.into(),
                org_id: org_id.into(),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(revoked_key_hashes)
    }

    async fn organization_has_super_admin(&self, org_id: &str) -> Result<bool> {
        self.organization.has_super_admin(&self.pool, org_id).await
    }

    async fn get_organization_users(&self, org_id: &str) -> Result<Vec<OrgMember>> {
        self.organization.get_users(&self.pool, org_id).await
    }

    async fn get_organization_users_paginated(
        &self,
        org_id: &str,
        query: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<OrgMember>> {
        self.organization
            .get_users_paginated(&self.pool, org_id, query, limit, offset)
            .await
    }

    async fn count_organization_users(&self, org_id: &str, query: Option<&str>) -> Result<i64> {
        self.organization
            .count_users(&self.pool, org_id, query)
            .await
    }

    async fn get_user_organizations(&self, user_id: &str) -> Result<Vec<OrgMembership>> {
        self.organization
            .get_orgs_by_user(&self.pool, user_id)
            .await
    }

    async fn get_user_organization(
        &self,
        user_id: &str,
        org_id: &str,
    ) -> Result<Option<OrgMembership>> {
        self.organization
            .get_membership(&self.pool, user_id, org_id)
            .await
    }
}

#[cfg(test)]
fn oauth_client_requires_super_admin(attrs: &JsonValue) -> bool {
    attrs.get("first_party").and_then(JsonValue::as_bool) == Some(true)
        || attrs.get("skip_consent").and_then(JsonValue::as_bool) == Some(true)
}

// ── sqlite integration tests ────────────────────────────────────────────────
//
// Each test runs against its own in-memory sqlite database with the real
// migrations applied (pool capped at one connection: every sqlite `:memory:`
// connection is a separate database).
#[cfg(all(test, feature = "sqlite"))]
mod sqlite_tests {
    use super::*;
    use crate::db::DbStore;
    use crate::ent::{
        CredentialType, Organization, Profile, TrustedAdminActor, TrustedAuditBoundary,
        TrustedAuditContext, TrustedAuditRequest, TrustedBackgroundActor, User,
    };

    async fn test_service() -> Service {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite pool");
        let service = Service::new(pool);
        service.migrate().await.expect("migrations apply");
        service
    }

    #[tokio::test]
    async fn schema_verification_requires_all_embedded_migrations() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let service = Service::new(pool);
        let error = service.verify_schema().await.unwrap_err();
        assert!(error.to_string().contains("run `stargate db migrate`"));
        service.migrate().await.unwrap();
        service.verify_schema().await.unwrap();
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = ?")
            .bind(MIGRATOR.iter().next().unwrap().version)
            .execute(&service.pool)
            .await
            .unwrap();
        assert!(
            service
                .verify_schema()
                .await
                .unwrap_err()
                .to_string()
                .contains("run `stargate db migrate`")
        );
    }

    #[tokio::test]
    async fn schema_verification_rejects_changed_migration_checksums_without_writing() {
        let service = test_service().await;
        let version = MIGRATOR.iter().next().unwrap().version;
        let altered = vec![0_u8];
        sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
            .bind(&altered)
            .bind(version)
            .execute(&service.pool)
            .await
            .unwrap();
        let error = service.verify_schema().await.unwrap_err().to_string();
        assert!(error.contains(&version.to_string()));
        assert!(error.contains("has been modified (checksum mismatch)"));
        assert!(!error.contains("run `stargate db migrate`"));
        let stored: Vec<u8> =
            sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version = ?")
                .bind(version)
                .fetch_one(&service.pool)
                .await
                .unwrap();
        assert_eq!(stored, altered);
    }

    fn trusted_ctx() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        )
    }

    fn bootstrap_ctx() -> TrustedAuditContext {
        TrustedAuditContext::system_control_plane()
    }

    fn saved_config(outcome: ConfigSaveOutcome) -> ConfigDocument {
        match outcome {
            ConfigSaveOutcome::Saved(document) => document,
            other => panic!("expected a saved configuration document, got {other:?}"),
        }
    }

    async fn config_document_count(svc: &Service) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM config_documents")
            .fetch_one(&svc.pool)
            .await
            .expect("count configuration documents")
    }

    #[tokio::test]
    async fn config_documents_append_versions_with_safe_transactional_audit() {
        let svc = test_service().await;
        let content = format!("header: SECRET_HEADER_VALUE\n{}", "é".repeat(20_000));
        let first = saved_config(
            svc.save_config_document(
                ConfigKind::Gateway,
                content.clone(),
                None,
                ConfigSource::AdminApi,
                trusted_ctx(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(first.kind, "gateway");
        assert_eq!(first.version, 1);
        assert_eq!(first.content, content);
        assert_eq!(first.revision, config_revision(&content));
        assert_eq!(first.source, "admin_api");
        assert_eq!(first.created_by.as_deref(), trusted_ctx().actor().id());
        assert!(ulid::Ulid::from_string(&first.id).is_ok());

        let events = audit_payloads(&svc).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["action"], "config_document.created");
        assert_eq!(events[0]["operation"], "create");
        assert_eq!(
            events[0]["resource"],
            serde_json::json!({"type": "config_document", "id": "gateway", "name": null})
        );
        assert_eq!(events[0]["scope"]["kind"], "control_plane");
        assert_eq!(
            events[0]["metadata"],
            serde_json::json!({"source": "admin_api"})
        );
        assert!(events[0]["before"].is_null());
        let first_snapshot = serde_json::json!({
            "kind": "gateway", "version": 1, "revision": first.revision, "sizeBytes": content.len(),
        });
        assert_eq!(events[0]["after"], first_snapshot);
        assert!(!events[0].to_string().contains("SECRET_HEADER_VALUE"));

        let second = saved_config(
            svc.save_config_document(
                ConfigKind::Gateway,
                "new content".to_string(),
                Some(first.revision.clone()),
                ConfigSource::AdminApi,
                trusted_ctx(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(second.version, 2);
        assert_ne!(second.id, first.id);
        assert_eq!(config_document_count(&svc).await, 2);
        assert_eq!(
            svc.get_active_config_document(ConfigKind::Gateway)
                .await
                .unwrap()
                .unwrap()
                .id,
            second.id
        );
        let events = audit_payloads(&svc).await;
        assert_eq!(events.len(), 2);
        assert_eq!(events[1]["action"], "config_document.updated");
        assert_eq!(events[1]["operation"], "update");
        assert_eq!(events[1]["before"], first_snapshot);
        assert_eq!(
            events[1]["after"],
            serde_json::json!({
                "kind": "gateway", "version": 2, "revision": second.revision, "sizeBytes": 11,
            })
        );
        let historical: String =
            sqlx::query_scalar("SELECT content FROM config_documents WHERE id = $1")
                .bind(&first.id)
                .fetch_one(&svc.pool)
                .await
                .unwrap();
        assert_eq!(historical, content);
    }

    #[tokio::test]
    async fn config_documents_conflict_or_remain_unchanged_without_new_rows_or_events() {
        let svc = test_service().await;
        assert!(
            svc.get_active_config_document(ConfigKind::Gateway)
                .await
                .unwrap()
                .is_none()
        );
        assert!(svc.get_config_revisions().await.unwrap().is_empty());
        let missing = svc
            .save_config_document(
                ConfigKind::Gateway,
                "content".to_string(),
                Some(config_revision("missing")),
                ConfigSource::AdminApi,
                trusted_ctx(),
            )
            .await
            .unwrap();
        assert!(matches!(
            missing,
            ConfigSaveOutcome::Conflict { current: None }
        ));
        assert_eq!(config_document_count(&svc).await, 0);
        assert!(audit_payloads(&svc).await.is_empty());

        let first = saved_config(
            svc.save_config_document(
                ConfigKind::Gateway,
                "first".to_string(),
                None,
                ConfigSource::AdminApi,
                trusted_ctx(),
            )
            .await
            .unwrap(),
        );
        let active = saved_config(
            svc.save_config_document(
                ConfigKind::Gateway,
                "second".to_string(),
                Some(first.revision.clone()),
                ConfigSource::AdminApi,
                trusted_ctx(),
            )
            .await
            .unwrap(),
        );

        for expected in [None, Some(first.revision), Some(config_revision("unknown"))] {
            // Even identical content must first satisfy the expected revision.
            let result = svc
                .save_config_document(
                    ConfigKind::Gateway,
                    active.content.clone(),
                    expected,
                    ConfigSource::AdminApi,
                    trusted_ctx(),
                )
                .await
                .unwrap();
            match result {
                ConfigSaveOutcome::Conflict {
                    current: Some(current),
                } => assert_eq!(current.id, active.id),
                other => panic!("expected a conflict with the active document, got {other:?}"),
            }
        }
        let unchanged = svc
            .save_config_document(
                ConfigKind::Gateway,
                active.content.clone(),
                Some(active.revision),
                ConfigSource::AdminApi,
                trusted_ctx(),
            )
            .await
            .unwrap();
        match unchanged {
            ConfigSaveOutcome::Unchanged(document) => assert_eq!(document.id, active.id),
            other => panic!("expected unchanged configuration, got {other:?}"),
        }
        assert_eq!(config_document_count(&svc).await, 2);
        assert_eq!(audit_payloads(&svc).await.len(), 2);
    }

    #[tokio::test]
    async fn config_documents_enforce_source_context_and_independent_kind_versions() {
        let svc = test_service().await;
        for source in [ConfigSource::Seed, ConfigSource::CliImport] {
            let invalid_contexts = [
                trusted_ctx(),
                TrustedAuditContext::background(
                    TrustedAuditBoundary::application(),
                    TrustedBackgroundActor::system(None),
                ),
                TrustedAuditContext::background(
                    TrustedAuditBoundary::control_plane(),
                    TrustedBackgroundActor::service("config-import"),
                ),
                TrustedAuditContext::application(
                    crate::ent::TrustedAuditActor::system(None),
                    TrustedAuditRequest::from_http(
                        ulid::Ulid::generate().to_string(),
                        None,
                        None,
                        None,
                    ),
                ),
            ];
            for context in invalid_contexts {
                let error = svc
                    .save_config_document(
                        ConfigKind::Gateway,
                        "content".to_string(),
                        None,
                        source,
                        context,
                    )
                    .await
                    .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("background system control-plane context")
                );
            }
        }
        for context in [bootstrap_ctx(), user_application_context("user")] {
            assert!(
                svc.save_config_document(
                    ConfigKind::Gateway,
                    "content".to_string(),
                    None,
                    ConfigSource::AdminApi,
                    context,
                )
                .await
                .is_err()
            );
        }
        assert_eq!(config_document_count(&svc).await, 0);
        assert!(audit_payloads(&svc).await.is_empty());

        let gateway = saved_config(
            svc.save_config_document(
                ConfigKind::Gateway,
                "gateway".to_string(),
                None,
                ConfigSource::Seed,
                bootstrap_ctx(),
            )
            .await
            .unwrap(),
        );
        let policies = saved_config(
            svc.save_config_document(
                ConfigKind::Policies,
                "policies".to_string(),
                None,
                ConfigSource::CliImport,
                TrustedAuditContext::background(
                    TrustedAuditBoundary::control_plane(),
                    TrustedBackgroundActor::system(Some("config-import".to_string())),
                ),
            )
            .await
            .unwrap(),
        );
        assert_eq!(gateway.version, 1);
        assert_eq!(policies.version, 1);
        assert_eq!(gateway.created_by, None);
        assert_eq!(policies.created_by, None);
        assert_eq!(gateway.source, "seed");
        assert_eq!(policies.source, "cli_import");

        let admin_key_id = "01JZ000000000000000000000K";
        let gateway = saved_config(
            svc.save_config_document(
                ConfigKind::Gateway,
                "updated gateway".to_string(),
                Some(gateway.revision),
                ConfigSource::AdminApi,
                TrustedAuditContext::admin_control_plane(
                    TrustedAdminActor::admin_key(admin_key_id),
                    TrustedAuditRequest::from_http(
                        ulid::Ulid::generate().to_string(),
                        None,
                        None,
                        None,
                    ),
                ),
            )
            .await
            .unwrap(),
        );
        assert_eq!(gateway.version, 2);
        assert_eq!(gateway.created_by.as_deref(), Some(admin_key_id));
        assert_eq!(
            svc.get_active_config_document(ConfigKind::Policies)
                .await
                .unwrap()
                .unwrap()
                .id,
            policies.id
        );
        assert_eq!(
            svc.get_config_revisions().await.unwrap(),
            vec![
                ConfigRevision {
                    kind: ConfigKind::Gateway,
                    version: gateway.version,
                    revision: gateway.revision
                },
                ConfigRevision {
                    kind: ConfigKind::Policies,
                    version: policies.version,
                    revision: policies.revision
                },
            ]
        );
        let events = audit_payloads(&svc).await;
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["metadata"]["source"], "seed");
        assert_eq!(events[1]["metadata"]["source"], "cli_import");
    }

    #[tokio::test]
    async fn config_document_is_rolled_back_when_audit_validation_fails() {
        let svc = test_service().await;
        let invalid = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http("", None, None, None),
        );
        assert!(
            svc.save_config_document(
                ConfigKind::Gateway,
                "content".to_string(),
                None,
                ConfigSource::AdminApi,
                invalid,
            )
            .await
            .is_err()
        );
        assert_eq!(config_document_count(&svc).await, 0);
        assert!(audit_payloads(&svc).await.is_empty());
        let document = saved_config(
            svc.save_config_document(
                ConfigKind::Gateway,
                "content".to_string(),
                None,
                ConfigSource::AdminApi,
                trusted_ctx(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(document.version, 1);
    }

    fn console_bootstrap_client(redirect_uri: &str) -> OAuthClient {
        OAuthClient::new(
            "stargate_console".to_string(),
            None,
            "Stargate Console".to_string(),
            Some("Built-in public client for the Stargate Console".to_string()),
            "none".to_string(),
            vec![
                "authorization_code".to_string(),
                "refresh_token".to_string(),
            ],
            vec!["code".to_string()],
            vec![redirect_uri.to_string()],
            vec![
                "openid".to_string(),
                "email".to_string(),
                "profile".to_string(),
                "offline_access".to_string(),
            ],
            Vec::new(),
            serde_json::json!({
                "first_party": true,
                "system": true,
            }),
        )
    }

    async fn create_test_user(svc: &Service, tag: &str) -> User {
        let profile = Profile::new(format!("{tag}@example.com"), tag.to_string());
        svc.create_user(
            profile,
            CredentialType::Password,
            "hash",
            None,
            trusted_ctx(),
        )
        .await
        .expect("create user")
    }

    async fn create_test_org(svc: &Service, name: &str) -> Organization {
        let attrs = serde_json::json!({});
        svc.create_organization(name, None, Some(&attrs), trusted_ctx())
            .await
            .expect("create organization")
    }

    #[tokio::test]
    async fn user_writes_reject_control_characters_in_names() {
        let svc = test_service().await;
        let profile = Profile::new(
            "dirty-name@example.com".to_string(),
            "dirty-name".to_string(),
        )
        .given_name(Some("Ada\nLovelace".to_string()));
        let error = svc
            .create_user(
                profile,
                CredentialType::Password,
                "hash",
                None,
                trusted_ctx(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("control characters"), "{error}");
        assert!(
            svc.get_user_by_email("dirty-name@example.com")
                .await
                .unwrap()
                .is_none()
        );

        let user = create_test_user(&svc, "clean-name").await;
        let mut changed = user.clone();
        changed.family_name = Some("Love\u{2028}lace".to_string());
        let error = svc.update_user(changed, trusted_ctx()).await.unwrap_err();
        assert!(error.to_string().contains("control characters"), "{error}");
        assert_eq!(
            svc.get_user_by_id(&user.id)
                .await
                .unwrap()
                .unwrap()
                .family_name,
            None
        );
    }

    #[tokio::test]
    async fn create_user_with_initial_membership_commits_one_correlated_operation() {
        let svc = test_service().await;
        let org = create_test_org(&svc, "initial-membership-org").await;
        let profile = Profile::new(
            "initial-member@example.com".to_string(),
            "initial-member".to_string(),
        );

        let user = svc
            .create_user(
                profile,
                CredentialType::Password,
                "INITIAL_MEMBERSHIP_PASSWORD_HASH",
                Some(NewOrganizationMembership {
                    organization_id: org.id.clone(),
                    role: "admin".to_string(),
                }),
                trusted_ctx(),
            )
            .await
            .expect("create user and initial membership");

        let membership = svc
            .get_user_organization(&user.id, &org.id)
            .await
            .expect("query membership")
            .expect("initial membership exists");
        assert_eq!(membership.role, "admin");
        assert!(
            svc.get_credential(&user.id, CredentialType::Password)
                .await
                .expect("query credential")
                .is_some()
        );

        let events = audit_payloads(&svc).await;
        let user_event = events
            .iter()
            .find(|event| event["action"] == "user.created" && event["resource"]["id"] == user.id)
            .expect("user event");
        let membership_event = events
            .iter()
            .find(|event| {
                event["action"] == "organization.member_added"
                    && event["after"]["user_id"] == user.id
            })
            .expect("membership event");
        let operation_id = user_event["operation_id"]
            .as_str()
            .expect("user event operation id");
        assert_eq!(
            membership_event["operation_id"].as_str(),
            Some(operation_id)
        );
        assert_eq!(user_event["metadata"]["organization_id"], org.id);
        assert_eq!(membership_event["after"]["role"], "admin");
    }

    #[tokio::test]
    async fn missing_initial_membership_organization_rolls_back_user_and_outbox() {
        let svc = test_service().await;
        let email = "missing-initial-org@example.com";

        let error = svc
            .create_user(
                Profile::new(email.to_string(), "missing-initial-org".to_string()),
                CredentialType::Password,
                "MISSING_INITIAL_ORG_PASSWORD_HASH",
                Some(NewOrganizationMembership {
                    organization_id: "01JZ0000000000000000000000".to_string(),
                    role: "member".to_string(),
                }),
                trusted_ctx(),
            )
            .await
            .expect_err("missing organization must reject creation");

        assert!(error.to_string().contains("organization not found"));
        assert!(
            svc.get_user_by_email(email)
                .await
                .expect("query rolled-back user")
                .is_none()
        );
        assert!(audit_payloads(&svc).await.is_empty());
    }

    #[tokio::test]
    async fn initial_membership_and_user_roll_back_when_outbox_validation_fails() {
        let svc = test_service().await;
        let org = create_test_org(&svc, "initial-membership-rollback-org").await;
        let baseline = audit_payloads(&svc).await.len();
        let email = "initial-membership-rollback@example.com";
        let invalid_context = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(
                ulid::Ulid::generate().to_string(),
                None,
                None,
                Some("x".repeat(513)),
            ),
        );

        let error = svc
            .create_user(
                Profile::new(email.to_string(), "initial-membership-rollback".to_string()),
                CredentialType::Password,
                "INITIAL_MEMBERSHIP_ROLLBACK_PASSWORD_HASH",
                Some(NewOrganizationMembership {
                    organization_id: org.id.clone(),
                    role: "member".to_string(),
                }),
                invalid_context,
            )
            .await
            .expect_err("invalid outbox event must roll back creation");

        assert!(error.to_string().contains("request.user_agent exceeds 512"));
        assert!(
            svc.get_user_by_email(email)
                .await
                .expect("query rolled-back user")
                .is_none()
        );
        assert_eq!(
            svc.count_organization_users(&org.id, None)
                .await
                .expect("count organization users"),
            0
        );
        assert_eq!(audit_payloads(&svc).await.len(), baseline);
    }

    #[tokio::test]
    async fn membership_defaults_and_upsert_updates_role_keeping_created_at() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "alice").await;
        let org = create_test_org(&svc, "acme").await;

        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .expect("add membership");

        let membership = svc
            .get_user_organization(&user.id, &org.id)
            .await
            .expect("query membership")
            .expect("membership exists");
        assert_eq!(membership.role, "member");
        assert_eq!(membership.organization.id, org.id);
        let member_since = membership.member_since;

        let error = svc
            .add_user_to_organization(
                &user.id,
                &org.id,
                "owner",
                OrganizationMembershipMutation::Create,
                trusted_ctx(),
            )
            .await
            .expect_err("create intent must not update an existing membership");
        assert!(error.to_string().contains("changed while authorizing"));

        // Re-adding upserts the role without duplicating the row or touching
        // the original membership timestamp.
        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "admin",
            OrganizationMembershipMutation::Update,
            trusted_ctx(),
        )
        .await
        .expect("upsert role");

        let membership = svc
            .get_user_organization(&user.id, &org.id)
            .await
            .expect("query membership")
            .expect("membership exists");
        assert_eq!(membership.role, "admin");
        assert_eq!(membership.member_since, member_since);
        assert_eq!(
            svc.count_organization_users(&org.id, None).await.unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn membership_lookup_is_none_for_non_members() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "alice").await;
        let org = create_test_org(&svc, "acme").await;

        assert!(
            svc.get_user_organization(&user.id, &org.id)
                .await
                .expect("query membership")
                .is_none()
        );
    }

    #[tokio::test]
    async fn membership_listings_carry_roles_in_both_directions() {
        let svc = test_service().await;
        let alice = create_test_user(&svc, "alice").await;
        let bob = create_test_user(&svc, "bob").await;
        let acme = create_test_org(&svc, "acme").await;
        let globex = create_test_org(&svc, "globex").await;

        svc.add_user_to_organization(
            &alice.id,
            &acme.id,
            "owner",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .unwrap();
        svc.add_user_to_organization(
            &alice.id,
            &globex.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .unwrap();
        svc.add_user_to_organization(
            &bob.id,
            &acme.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .unwrap();

        let mut alice_orgs = svc.get_user_organizations(&alice.id).await.unwrap();
        alice_orgs.sort_by(|a, b| a.organization.name.cmp(&b.organization.name));
        assert_eq!(alice_orgs.len(), 2);
        assert_eq!(alice_orgs[0].organization.id, acme.id);
        assert_eq!(alice_orgs[0].role, "owner");
        assert_eq!(alice_orgs[1].organization.id, globex.id);
        assert_eq!(alice_orgs[1].role, "member");

        let mut members = svc
            .get_organization_users_paginated(&acme.id, None, 10, 0)
            .await
            .unwrap();
        members.sort_by(|a, b| a.user.nickname.cmp(&b.user.nickname));
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].user.id, alice.id);
        assert_eq!(members[0].role, "owner");
        assert_eq!(members[1].user.id, bob.id);
        assert_eq!(members[1].role, "member");
    }

    #[tokio::test]
    async fn user_pages_walk_ids_backwards_with_an_optional_organization() {
        let svc = test_service().await;
        let mut users = Vec::new();
        for tag in ["alice", "bob", "carol", "dave"] {
            users.push(create_test_user(&svc, tag).await.id);
        }
        users.sort_unstable_by(|left, right| right.cmp(left));
        let acme = create_test_org(&svc, "acme").await;
        for member in [&users[0], &users[2], &users[3]] {
            svc.add_user_to_organization(
                member,
                &acme.id,
                "member",
                OrganizationMembershipMutation::Create,
                trusted_ctx(),
            )
            .await
            .unwrap();
        }
        let ids = |page: Vec<User>| page.into_iter().map(|user| user.id).collect::<Vec<_>>();

        assert_eq!(
            ids(svc.users_before(None, None, 3).await.unwrap()),
            users[..3]
        );
        assert_eq!(
            ids(svc.users_before(None, Some(&users[2]), 3).await.unwrap()),
            users[3..]
        );
        assert_eq!(
            ids(svc.users_before(Some(&acme.id), None, 2).await.unwrap()),
            [users[0].clone(), users[2].clone()]
        );
        assert_eq!(
            ids(svc
                .users_before(Some(&acme.id), Some(&users[0]), 5)
                .await
                .unwrap()),
            users[2..]
        );
        assert!(
            svc.users_before(Some("missing"), None, 5)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn member_pages_read_the_organization_index_in_order() {
        use sqlx::Row;

        let svc = test_service().await;
        let indexes = sqlx::query_scalar::<_, String>(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'user_organizations'",
        )
        .fetch_all(&svc.pool)
        .await
        .unwrap();
        assert!(
            indexes
                .iter()
                .any(|name| name == "idx_user_organizations_org_user")
        );
        assert!(
            !indexes
                .iter()
                .any(|name| name == "idx_user_organizations_org_id")
        );

        let sql = UserRepository::page_by_id_sql(true, true);
        let plan = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
            .bind("org")
            .bind("user")
            .bind(10_i64)
            .fetch_all(&svc.pool)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>();
        assert!(
            plan.iter()
                .any(|step| step.contains("idx_user_organizations_org_user")),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|step| step.contains("TEMP B-TREE")),
            "{plan:?}"
        );
    }

    #[tokio::test]
    async fn user_api_key_org_binding_flows_to_auth_lookup() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "alice").await;
        let org = create_test_org(&svc, "acme").await;
        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .unwrap();

        svc.create_user_api_key(
            &user.id,
            "hash-bound",
            "bound",
            None,
            Some(&org.id),
            trusted_ctx(),
        )
        .await
        .expect("create bound key");
        svc.create_user_api_key(
            &user.id,
            "hash-unbound",
            "unbound",
            None,
            None,
            trusted_ctx(),
        )
        .await
        .expect("create unbound key");

        let bound = svc
            .get_api_key_auth_by_hash("hash-bound")
            .await
            .expect("query bound key")
            .expect("bound key exists");
        assert_eq!(bound.org_id.as_deref(), Some(org.id.as_str()));
        assert!(!bound.api_key.revoked);

        let unbound = svc
            .get_api_key_auth_by_hash("hash-unbound")
            .await
            .expect("query unbound key")
            .expect("unbound key exists");
        assert_eq!(unbound.org_id, None);
    }

    #[tokio::test]
    async fn service_account_api_key_inherits_org_in_auth_lookup() {
        let svc = test_service().await;
        let org = create_test_org(&svc, "acme").await;
        let sa = svc
            .create_service_account(
                "worker",
                None,
                Some(&org.id),
                Some(&serde_json::json!({ "quota": "service-plan", "role": "admin" })),
                trusted_ctx(),
            )
            .await
            .expect("create service account");

        let key_attrs = serde_json::json!({ "tier": "key-plan" });
        svc.create_service_account_api_key(
            &sa.id,
            "hash-sa",
            "sa-key",
            Some(key_attrs.clone()),
            trusted_ctx(),
        )
        .await
        .expect("create sa key");

        let auth = svc
            .get_api_key_auth_by_hash("hash-sa")
            .await
            .expect("query sa key")
            .expect("sa key exists");
        assert_eq!(auth.org_id.as_deref(), Some(org.id.as_str()));
        assert_eq!(auth.api_key.attrs, key_attrs);
        assert_eq!(sa.attrs["quota"], "service-plan");
    }

    #[tokio::test]
    async fn service_account_attrs_are_defaulted_replaced_and_preserved_when_omitted() {
        let svc = test_service().await;
        let attrs = serde_json::json!({ "rate_limit": "default", "marker": "initial" });
        let account = svc
            .create_service_account("worker", None, None, Some(&attrs), trusted_ctx())
            .await
            .expect("create service account");
        assert_eq!(account.attrs, attrs);
        assert_eq!(
            svc.get_service_account_by_id(&account.id)
                .await
                .expect("read service account")
                .expect("service account exists")
                .attrs,
            attrs
        );

        let renamed = svc
            .update_service_account(&account.id, "renamed", Some("desc"), None, trusted_ctx())
            .await
            .expect("update without attrs");
        assert_eq!(renamed.name, "renamed");
        assert_eq!(renamed.attrs, attrs);

        let cleared = svc
            .update_service_account(
                &account.id,
                "renamed",
                Some("desc"),
                Some(&serde_json::json!({})),
                trusted_ctx(),
            )
            .await
            .expect("update with empty attrs");
        assert_eq!(cleared.attrs, serde_json::json!({}));

        let defaulted = svc
            .create_service_account("plain", None, None, None, trusted_ctx())
            .await
            .expect("create without attrs");
        assert_eq!(defaulted.attrs, serde_json::json!({}));
    }

    async fn assert_key_revoked(svc: &Service, hash: &str, expected: bool) {
        let auth = svc
            .get_api_key_auth_by_hash(hash)
            .await
            .expect("query key")
            .expect("key row exists");
        assert_eq!(auth.api_key.revoked, expected, "revoked state of {hash}");
    }

    async fn audit_payloads(svc: &Service) -> Vec<JsonValue> {
        let payloads: Vec<String> =
            sqlx::query_scalar("SELECT payload FROM outbox_events ORDER BY seq")
                .fetch_all(&svc.pool)
                .await
                .expect("read audit outbox payloads");
        payloads
            .into_iter()
            .map(|payload| serde_json::from_str(&payload).expect("valid audit JSON"))
            .collect()
    }

    fn audit_event_by_action<'a>(events: &'a [JsonValue], action: &str) -> &'a JsonValue {
        events
            .iter()
            .find(|event| event["action"] == action)
            .unwrap_or_else(|| panic!("missing audit action {action}"))
    }

    fn anonymous_application_context() -> TrustedAuditContext {
        TrustedAuditContext::application(
            crate::ent::TrustedAuditActor::anonymous(),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        )
    }

    fn user_application_context(user_id: &str) -> TrustedAuditContext {
        TrustedAuditContext::application(
            crate::ent::TrustedAuditActor::user(user_id),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        )
    }

    async fn create_identity(svc: &Service, email: &str, nickname: &str) -> Result<User> {
        svc.create_user(
            Profile::new(email.to_string(), nickname.to_string()).phone_number(Some(format!(
                "+39{}",
                &ulid::Ulid::generate().to_string()[17..]
            ))),
            CredentialType::Password,
            "hash",
            None,
            trusted_ctx(),
        )
        .await
    }

    /// A valid 254-octet address, unique per call so repeated runs against a
    /// shared PostgreSQL database do not collide.
    fn email_254() -> String {
        format!(
            "{}@{}.{}.{}.{}",
            ulid::Ulid::generate().to_string().to_lowercase(),
            "b".repeat(63),
            "c".repeat(63),
            "e".repeat(63),
            "f".repeat(35)
        )
    }

    fn nickname_254() -> String {
        format!(
            "{}{}",
            "n".repeat(228),
            ulid::Ulid::generate().to_string().to_lowercase()
        )
    }

    #[tokio::test]
    async fn logins_resolve_canonical_emails_and_nicknames_by_shape() {
        let svc = test_service().await;
        let user = create_identity(&svc, " Alice@Example.COM ", " Alice ")
            .await
            .expect("create user");
        assert_eq!(user.email, "alice@example.com");
        assert_eq!(user.nickname, "alice");

        for login in [
            "alice@example.com",
            "ALICE@example.com",
            " Alice@Example.com",
            "alice",
            "ALICE",
            " Alice ",
        ] {
            let found = svc
                .get_user_by_login(login)
                .await
                .expect("lookup")
                .unwrap_or_else(|| panic!("{login:?} must find the account"));
            assert_eq!(found.id, user.id);
        }
        let phone = user.phone_number.clone().expect("phone");
        assert!(svc.get_user_by_login(&phone).await.unwrap().is_none());

        // One mailbox is one account, one handle is one account.
        assert!(
            create_identity(&svc, "ALICE@example.com", "alice-2")
                .await
                .is_err()
        );
        assert!(
            create_identity(&svc, "other@example.com", "ALICE")
                .await
                .is_err()
        );

        let mut changed = user.clone();
        changed.email = "Alice.New@Example.com".to_string();
        let updated = svc
            .update_user(changed, trusted_ctx())
            .await
            .expect("update user");
        assert_eq!(updated.email, "alice.new@example.com");
        assert_eq!(updated.nickname, "alice");
    }

    #[tokio::test]
    async fn email_column_accepts_254_characters_and_rejects_more() {
        let svc = test_service().await;
        let accepted = email_254();
        let user = create_identity(&svc, &accepted, "email-254")
            .await
            .expect("254-octet email");
        assert_eq!(user.email, accepted);

        let rejected = format!("{accepted}d");
        assert_eq!(rejected.len(), 255);
        let error = create_identity(&svc, &rejected, "email-255")
            .await
            .expect_err("255-octet email");
        assert!(error.to_string().contains("254"), "{error}");
    }

    #[tokio::test]
    async fn nickname_column_accepts_254_characters_and_rejects_more() {
        let svc = test_service().await;

        // Callers that omit the nickname default it to the email.
        let email = email_254();
        let user = create_identity(&svc, &email, &email)
            .await
            .expect("default nickname at 254 octets");
        assert_eq!(user.nickname, email);

        let at_limit = nickname_254();
        let user = create_identity(&svc, &email_254(), &at_limit)
            .await
            .expect("explicit 254-octet nickname");
        assert_eq!(user.nickname, at_limit);

        let error = create_identity(&svc, &email_254(), &format!("{at_limit}n"))
            .await
            .expect_err("255-octet nickname");
        assert!(error.to_string().contains("nickname"), "{error}");
    }

    #[tokio::test]
    async fn nicknames_cannot_claim_another_accounts_address() {
        let svc = test_service().await;
        assert!(
            create_identity(&svc, "mallory@example.com", "victim@example.com")
                .await
                .is_err()
        );

        // The default nickname is the account's own address, in any casing.
        let user = create_identity(&svc, "carol@example.com", "Carol@Example.com")
            .await
            .expect("own address as nickname");
        assert_eq!(user.nickname, "carol@example.com");

        // It follows the address when the email changes.
        let mut changed = user.clone();
        changed.email = "carol@new.example.com".to_string();
        let updated = svc
            .update_user(changed, trusted_ctx())
            .await
            .expect("update email");
        assert_eq!(updated.nickname, "carol@new.example.com");

        // An explicit foreign address is refused on update too.
        let mut squatting = updated.clone();
        squatting.nickname = "victim@example.com".to_string();
        assert!(svc.update_user(squatting, trusted_ctx()).await.is_err());

        let victim = create_identity(&svc, "Victim@Example.com", "victim")
            .await
            .expect("create victim");
        let found = svc
            .get_user_by_login("VICTIM@example.com")
            .await
            .expect("lookup")
            .expect("victim by email");
        assert_eq!(found.id, victim.id);
    }

    #[tokio::test]
    async fn audit_user_lifecycle_uses_control_plane_safe_snapshots_without_legacy_writes() {
        let svc = test_service().await;
        let create_secret = "CREATE_PASSWORD_HASH_SECRET";
        let attrs_secret = "USER_ATTRS_SECRET";
        let profile = Profile::new("alice@example.com".to_string(), "alice".to_string())
            .given_name(Some("Private Given Name".to_string()))
            .family_name(Some("Private Family Name".to_string()))
            .phone_number(Some("PRIVATE_PHONE".to_string()))
            .picture(Some("PRIVATE_PICTURE".to_string()))
            .attrs(serde_json::json!({ "secret": attrs_secret }));

        let user = svc
            .create_user(
                profile,
                CredentialType::Password,
                create_secret,
                None,
                trusted_ctx(),
            )
            .await
            .expect("create user");

        let mut changed = user.clone();
        changed.email = "alice.updated@example.com".to_string();
        changed.nickname = "alice-updated".to_string();
        changed.given_name = Some("Still Private".to_string());
        changed.attrs = serde_json::json!({ "secret": "UPDATED_ATTR_SECRET" });
        svc.update_user(changed, trusted_ctx())
            .await
            .expect("update user");
        svc.delete_user(&user.id, trusted_ctx())
            .await
            .expect("delete user");

        let events = audit_payloads(&svc).await;
        assert_eq!(events.len(), 3);
        let created = audit_event_by_action(&events, "user.created");
        assert_eq!(created["scope"]["kind"], "control_plane");
        assert_eq!(created["actor"]["type"], "admin");
        assert_eq!(created["resource"]["type"], "user");
        assert_eq!(created["resource"]["id"], user.id);
        assert!(created["before"].is_null());
        assert_eq!(
            created["after"],
            serde_json::json!({ "email": "alice@example.com", "nickname": "alice" })
        );
        assert_eq!(created["metadata"]["source"], "admin_api");

        let updated = audit_event_by_action(&events, "user.updated");
        assert_eq!(
            updated["before"],
            serde_json::json!({ "email": "alice@example.com", "nickname": "alice" })
        );
        assert_eq!(
            updated["after"],
            serde_json::json!({
                "email": "alice.updated@example.com",
                "nickname": "alice-updated",
            })
        );
        assert_eq!(
            updated["metadata"]["changed_fields"],
            serde_json::json!(["email", "nickname", "given_name", "attrs"])
        );

        let deleted = audit_event_by_action(&events, "user.deleted");
        assert_eq!(deleted["operation"], "delete");
        assert_eq!(
            deleted["before"],
            serde_json::json!({
                "email": "alice.updated@example.com",
                "nickname": "alice-updated",
            })
        );
        assert!(deleted["after"].is_null());
        assert_eq!(deleted["metadata"]["revoked_api_key_count"], 0);

        let serialized = serde_json::to_string(&events).expect("serialize events");
        for prohibited in [
            create_secret,
            attrs_secret,
            "UPDATED_ATTR_SECRET",
            "Private Given Name",
            "Private Family Name",
            "PRIVATE_PHONE",
            "PRIVATE_PICTURE",
        ] {
            assert!(!serialized.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[tokio::test]
    async fn audit_non_admin_user_and_credential_events_use_explicit_application_contexts() {
        let svc = test_service().await;
        let initial_hash = "INITIAL_PASSWORD_HASH_SECRET";
        let profile = Profile::new("signup@example.com".to_string(), "signup".to_string());
        let user = svc
            .create_user(
                profile,
                CredentialType::Password,
                initial_hash,
                None,
                anonymous_application_context(),
            )
            .await
            .expect("signup user");

        let mut social_update = user.clone();
        social_update.picture = Some("SOCIAL_PICTURE_SECRET".to_string());
        let social_context = TrustedAuditContext::application(
            crate::ent::TrustedAuditActor::external_identity("github:verified-subject"),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
        );
        svc.update_user(social_update, social_context)
            .await
            .expect("social update");

        let changed_hash = "CHANGED_PASSWORD_HASH_SECRET";
        svc.change_password(&user.id, changed_hash, user_application_context(&user.id))
            .await
            .expect("change password");
        let rehashed = "REHASHED_PASSWORD_HASH_SECRET";
        assert!(
            svc.rehash_credential(
                &user.id,
                changed_hash,
                rehashed,
                TrustedAuditContext::background(
                    crate::ent::TrustedAuditBoundary::application(),
                    crate::ent::TrustedBackgroundActor::system(None),
                ),
            )
            .await
            .expect("rehash credential")
        );

        let events = audit_payloads(&svc).await;
        let created = audit_event_by_action(&events, "user.created");
        assert_eq!(created["scope"]["kind"], "application");
        assert_eq!(created["actor"]["type"], "anonymous");
        assert_eq!(created["metadata"]["source"], "signup");

        let updated = audit_event_by_action(&events, "user.updated");
        assert_eq!(updated["scope"]["kind"], "application");
        assert_eq!(updated["actor"]["type"], "external_identity");
        assert_eq!(updated["actor"]["id"], "github:verified-subject");
        assert_eq!(updated["metadata"]["source"], "github");
        assert_eq!(
            updated["metadata"]["changed_fields"],
            serde_json::json!(["picture"])
        );

        let password_changed = audit_event_by_action(&events, "credential.password_changed");
        assert_eq!(password_changed["actor"]["type"], "user");
        assert_eq!(password_changed["actor"]["id"], user.id);
        assert_eq!(password_changed["scope"]["kind"], "application");
        assert!(password_changed["before"].is_null());
        assert!(password_changed["after"].is_null());
        assert_eq!(
            password_changed["metadata"],
            serde_json::json!({
                "credential_type": "password",
                "source": "password_reset",
            })
        );

        let credential_rehashed = audit_event_by_action(&events, "credential.rehashed");
        assert_eq!(credential_rehashed["actor"]["type"], "system");
        assert!(credential_rehashed["actor"]["id"].is_null());
        assert!(credential_rehashed["request"].is_null());
        assert_eq!(credential_rehashed["scope"]["kind"], "application");
        assert_eq!(
            credential_rehashed["metadata"],
            serde_json::json!({ "credential_type": "password", "trigger": "login" })
        );

        let serialized = serde_json::to_string(&events).expect("serialize events");
        for prohibited in [
            initial_hash,
            changed_hash,
            rehashed,
            "SOCIAL_PICTURE_SECRET",
        ] {
            assert!(!serialized.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[tokio::test]
    async fn audit_organization_and_membership_events_remain_control_plane_and_safe() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "member").await;
        let attrs = serde_json::json!({ "secret": "ORGANIZATION_ATTR_SECRET" });
        let org = svc
            .create_organization(
                "Acme",
                Some("ORGANIZATION_DESCRIPTION_SECRET"),
                Some(&attrs),
                trusted_ctx(),
            )
            .await
            .expect("create organization");
        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "owner",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .expect("add membership");
        svc.update_organization(
            &org.id,
            "Acme Updated",
            Some("UPDATED_DESCRIPTION_SECRET"),
            Some(&serde_json::json!({ "secret": "UPDATED_ORG_ATTR_SECRET" })),
            trusted_ctx(),
        )
        .await
        .expect("update organization");
        svc.remove_user_from_organization(&user.id, &org.id, trusted_ctx())
            .await
            .expect("remove membership");
        svc.delete_organization(&org.id, trusted_ctx())
            .await
            .expect("delete organization");

        let events = audit_payloads(&svc).await;
        for action in [
            "organization.created",
            "organization.updated",
            "organization.member_added",
            "organization.member_removed",
            "organization.deleted",
        ] {
            assert_eq!(
                audit_event_by_action(&events, action)["scope"]["kind"],
                "control_plane",
                "unexpected scope for {action}"
            );
        }

        let created = audit_event_by_action(&events, "organization.created");
        assert_eq!(created["after"], serde_json::json!({ "name": "Acme" }));
        let updated = audit_event_by_action(&events, "organization.updated");
        assert_eq!(updated["before"], serde_json::json!({ "name": "Acme" }));
        assert_eq!(
            updated["after"],
            serde_json::json!({ "name": "Acme Updated" })
        );
        assert_eq!(
            updated["metadata"]["changed_fields"],
            serde_json::json!(["name", "description", "attrs"])
        );

        let membership_id = format!("{}:{}", org.id, user.id);
        let added = audit_event_by_action(&events, "organization.member_added");
        assert_eq!(added["resource"]["type"], "organization_membership");
        assert_eq!(added["resource"]["id"], membership_id);
        assert_eq!(
            added["after"],
            serde_json::json!({
                "organization_id": org.id,
                "user_id": user.id,
                "role": "owner",
            })
        );
        let removed = audit_event_by_action(&events, "organization.member_removed");
        assert_eq!(removed["before"], added["after"]);
        assert!(removed["after"].is_null());
        assert_eq!(removed["metadata"]["revoked_api_key_count"], 0);
        let deleted = audit_event_by_action(&events, "organization.deleted");
        assert_eq!(
            deleted["before"],
            serde_json::json!({ "name": "Acme Updated" })
        );

        let serialized = serde_json::to_string(&events).expect("serialize events");
        for prohibited in [
            "ORGANIZATION_ATTR_SECRET",
            "ORGANIZATION_DESCRIPTION_SECRET",
            "UPDATED_DESCRIPTION_SECRET",
            "UPDATED_ORG_ATTR_SECRET",
        ] {
            assert!(!serialized.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[tokio::test]
    async fn audit_super_admin_bootstrap_writes_two_distinct_events_with_one_timestamp() {
        let svc = test_service().await;
        let context = TrustedAuditContext::system_control_plane();
        let user = svc
            .create_super_admin_user(
                Profile::new("root@example.com".to_string(), "root".to_string()),
                CredentialType::Password,
                "BOOTSTRAP_PASSWORD_HASH_SECRET",
                context,
            )
            .await
            .expect("bootstrap super admin");

        let events = audit_payloads(&svc).await;
        assert_eq!(events.len(), 2);
        let user_event = audit_event_by_action(&events, "user.created");
        let grant_event = audit_event_by_action(&events, "super_admin.granted");
        assert_ne!(user_event["event_id"], grant_event["event_id"]);
        assert_eq!(user_event["occurred_at"], grant_event["occurred_at"]);
        assert_eq!(user_event["scope"]["kind"], "control_plane");
        assert_eq!(grant_event["scope"]["kind"], "control_plane");
        assert_eq!(user_event["actor"]["type"], "system");
        assert!(user_event["request"].is_null());
        assert_eq!(
            grant_event["after"],
            serde_json::json!({ "user_id": user.id, "active": true })
        );
        assert_eq!(grant_event["metadata"]["source"], "cli_bootstrap");
        assert!(
            !serde_json::to_string(&events)
                .expect("serialize events")
                .contains("BOOTSTRAP_PASSWORD_HASH_SECRET")
        );
    }

    #[tokio::test]
    async fn instance_bootstrap_is_atomic_and_idempotent() {
        let svc = test_service().await;
        let redirect_uri = "https://identity.example.com/stargate/auth/callback";
        let result = svc
            .bootstrap_instance(
                Some(Profile::new(
                    "root@example.com".to_string(),
                    "root".to_string(),
                )),
                Some("BOOTSTRAP_PASSWORD_HASH_SECRET"),
                console_bootstrap_client(redirect_uri),
                bootstrap_ctx(),
            )
            .await
            .expect("bootstrap instance");

        assert!(result.super_admin_created);
        assert!(result.oauth_client_created);
        assert!(svc.super_admin_exists().await.expect("query super admin"));
        let client = svc
            .get_oauth_client_by_client_id("stargate_console")
            .await
            .expect("query OAuth client")
            .expect("OAuth client exists");
        assert_eq!(client.redirect_uris.as_slice(), &[redirect_uri]);

        let events = audit_payloads(&svc).await;
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|event| event["metadata"]["source"] == "cli_bootstrap")
        );
        assert!(
            events
                .iter()
                .all(|event| event["occurred_at"] == events[0]["occurred_at"])
        );

        let second = svc
            .bootstrap_instance(
                None,
                None,
                console_bootstrap_client(redirect_uri),
                bootstrap_ctx(),
            )
            .await
            .expect("repeat bootstrap");
        assert_eq!(
            second,
            InstanceBootstrapResult {
                super_admin_created: false,
                oauth_client_created: false,
            }
        );
        assert_eq!(audit_payloads(&svc).await.len(), 3);
    }

    #[tokio::test]
    async fn instance_bootstrap_repairs_missing_console_oauth_client() {
        let svc = test_service().await;
        svc.create_super_admin_user(
            Profile::new("root@example.com".to_string(), "root".to_string()),
            CredentialType::Password,
            "BOOTSTRAP_PASSWORD_HASH_SECRET",
            bootstrap_ctx(),
        )
        .await
        .expect("bootstrap super admin");

        let result = svc
            .bootstrap_instance(
                None,
                None,
                console_bootstrap_client("https://identity.example.com/stargate/auth/callback"),
                bootstrap_ctx(),
            )
            .await
            .expect("repair OAuth client");

        assert!(!result.super_admin_created);
        assert!(result.oauth_client_created);
        assert!(
            svc.get_oauth_client_by_client_id("stargate_console")
                .await
                .expect("query OAuth client")
                .is_some()
        );
    }

    #[tokio::test]
    async fn incompatible_console_oauth_client_rolls_back_first_admin() {
        let svc = test_service().await;
        svc.create_oauth_client(
            console_bootstrap_client("https://wrong.example.com/callback"),
            trusted_ctx(),
            oauth_client_requires_super_admin,
        )
        .await
        .expect("create incompatible client");

        let error = svc
            .bootstrap_instance(
                Some(Profile::new(
                    "root@example.com".to_string(),
                    "root".to_string(),
                )),
                Some("BOOTSTRAP_PASSWORD_HASH_SECRET"),
                console_bootstrap_client("https://identity.example.com/stargate/auth/callback"),
                bootstrap_ctx(),
            )
            .await
            .expect_err("incompatible client must fail");

        assert!(error.to_string().contains("redirect_uris"));
        assert!(!svc.super_admin_exists().await.expect("query super admin"));
        assert!(
            svc.get_user_by_email("root@example.com")
                .await
                .expect("query rolled-back user")
                .is_none()
        );
    }

    #[tokio::test]
    async fn audit_validation_failure_rolls_back_business_mutation_and_outbox() {
        let svc = test_service().await;
        let invalid_request = TrustedAuditRequest::from_http(
            ulid::Ulid::generate().to_string(),
            None,
            None,
            Some("x".repeat(513)),
        );
        let context = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            invalid_request,
        );
        let email = "rollback@example.com";

        let result = svc
            .create_user(
                Profile::new(email.to_string(), "rollback".to_string()),
                CredentialType::Password,
                "ROLLBACK_PASSWORD_HASH_SECRET",
                None,
                context,
            )
            .await;
        assert!(
            result
                .expect_err("oversized request fact must reject event")
                .to_string()
                .contains("request.user_agent exceeds 512")
        );
        assert!(
            svc.get_user_by_email(email)
                .await
                .expect("query rolled-back user")
                .is_none()
        );
        assert!(audit_payloads(&svc).await.is_empty());
    }

    fn test_oauth_client(client_id: &str, secret_hash: Option<&str>) -> OAuthClient {
        OAuthClient::new(
            client_id.to_string(),
            secret_hash.map(str::to_string),
            "Audit Client".to_string(),
            Some("OAUTH_DESCRIPTION_SECRET".to_string()),
            "client_secret_basic".to_string(),
            vec!["client_credentials".to_string()],
            vec!["code".to_string()],
            vec!["https://client.example/callback".to_string()],
            vec!["openid".to_string()],
            vec!["gateway".to_string()],
            serde_json::json!({ "secret": "OAUTH_ATTRS_SECRET" }),
        )
    }

    #[tokio::test]
    async fn oauth_consent_grant_and_revoke_are_audited_for_the_owner_only() {
        let svc = test_service().await;
        let client = svc
            .create_oauth_client(
                console_bootstrap_client("https://app.example.com/callback"),
                trusted_ctx(),
                oauth_client_requires_super_admin,
            )
            .await
            .expect("create client");
        let user = svc
            .create_user(
                Profile::new("consent@example.com".to_string(), "consent".to_string()),
                CredentialType::Password,
                "CONSENT_PASSWORD_HASH",
                None,
                anonymous_application_context(),
            )
            .await
            .expect("create user");
        let consent = || NewOAuthConsent {
            client_id: client.client_id.clone(),
            user_id: user.id.clone(),
            scopes: vec!["openid".to_string(), "email".to_string()],
            audiences: vec![],
            expires_at: None,
            attrs: serde_json::json!({}),
        };

        let foreign = svc
            .upsert_oauth_consent(consent(), user_application_context("someone-else"))
            .await;
        assert!(foreign.is_err(), "another user cannot grant consent");

        let granted = svc
            .upsert_oauth_consent(consent(), user_application_context(&user.id))
            .await
            .expect("grant consent");
        svc.upsert_oauth_consent(consent(), user_application_context(&user.id))
            .await
            .expect("grant again");
        assert_eq!(
            svc.list_active_oauth_consents(&user.id)
                .await
                .expect("list consents")
                .len(),
            1
        );

        let revoked = svc
            .revoke_oauth_consent(
                &user.id,
                &client.client_id,
                user_application_context(&user.id),
            )
            .await
            .expect("revoke consent");
        assert!(revoked.is_some_and(|consent| consent.revoked_at.is_some()));
        assert!(
            svc.revoke_oauth_consent(
                &user.id,
                &client.client_id,
                user_application_context(&user.id)
            )
            .await
            .expect("revoke again")
            .is_none()
        );
        assert!(
            svc.get_active_oauth_consent(&user.id, &client.client_id)
                .await
                .expect("get consent")
                .is_none()
        );

        let events = audit_payloads(&svc).await;
        let consent_events = events_for_resource(&events, "oauth_consent", &granted.id);
        let actions: Vec<_> = consent_events
            .iter()
            .map(|event| event["action"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(
            actions,
            [
                "oauth_consent.granted",
                "oauth_consent.updated",
                "oauth_consent.revoked"
            ]
        );
        for event in &consent_events {
            assert_eq!(event["actor"]["type"], "user");
            assert_eq!(event["actor"]["id"], user.id);
            assert_eq!(event["scope"]["kind"], "application");
        }
        assert_eq!(consent_events[0]["operation"], "create");
        assert_eq!(consent_events[1]["operation"], "update");
        assert_eq!(consent_events[2]["after"]["revoked"], true);
    }

    fn events_for_resource<'a>(
        events: &'a [JsonValue],
        resource_type: &str,
        resource_id: &str,
    ) -> Vec<&'a JsonValue> {
        events
            .iter()
            .filter(|event| {
                event["resource"]["type"] == resource_type && event["resource"]["id"] == resource_id
            })
            .collect()
    }

    #[tokio::test]
    async fn audit_oauth_client_lifecycle_uses_semantic_actions_and_never_serializes_secrets() {
        let svc = test_service().await;
        let client_id = format!("audit-client-{}", ulid::Ulid::generate());
        let initial_hash = "OAUTH_INITIAL_SECRET_HASH";
        let rotated_hash = "OAUTH_ROTATED_SECRET_HASH";
        let client = svc
            .create_oauth_client(
                test_oauth_client(&client_id, Some(initial_hash)),
                trusted_ctx(),
                oauth_client_requires_super_admin,
            )
            .await
            .expect("create OAuth client");

        let mut changed = client.clone();
        changed.name = "Audit Client Updated".to_string();
        changed.description = Some("OAUTH_UPDATED_DESCRIPTION_SECRET".to_string());
        changed.scopes = sqlx::types::Json(vec!["openid".to_string(), "profile".to_string()]);
        changed.attrs = serde_json::json!({ "secret": "OAUTH_UPDATED_ATTRS_SECRET" });
        svc.update_oauth_client(changed, trusted_ctx(), oauth_client_requires_super_admin)
            .await
            .expect("update OAuth client");
        svc.set_oauth_client_enabled(
            &client_id,
            false,
            trusted_ctx(),
            oauth_client_requires_super_admin,
        )
        .await
        .expect("disable OAuth client");
        svc.set_oauth_client_enabled(
            &client_id,
            true,
            trusted_ctx(),
            oauth_client_requires_super_admin,
        )
        .await
        .expect("enable OAuth client");
        svc.update_oauth_client_secret_hash(
            &client_id,
            Some(rotated_hash),
            trusted_ctx(),
            oauth_client_requires_super_admin,
        )
        .await
        .expect("rotate OAuth client secret");
        svc.delete_oauth_client(&client_id, trusted_ctx(), oauth_client_requires_super_admin)
            .await
            .expect("delete OAuth client");

        let events = audit_payloads(&svc).await;
        let client_events = events_for_resource(&events, "oauth_client", &client_id);
        let actions: Vec<&str> = client_events
            .iter()
            .map(|event| event["action"].as_str().expect("action string"))
            .collect();
        assert_eq!(
            actions,
            vec![
                "oauth_client.created",
                "oauth_client.updated",
                "oauth_client.disabled",
                "oauth_client.enabled",
                "oauth_client.secret_rotated",
                "oauth_client.deleted",
            ]
        );
        for event in &client_events {
            assert_eq!(event["scope"]["kind"], "control_plane");
            assert_eq!(event["actor"]["type"], "admin");
            assert_eq!(event["metadata"]["source"], "admin_api");
        }

        let created = client_events[0];
        assert!(created["before"].is_null());
        assert_eq!(created["after"]["name"], "Audit Client");
        assert_eq!(created["after"]["enabled"], true);
        assert!(created["after"].get("description").is_none());
        assert!(created["after"].get("attrs").is_none());
        let updated = client_events[1];
        assert_eq!(updated["before"]["name"], "Audit Client");
        assert_eq!(updated["after"]["name"], "Audit Client Updated");
        assert_eq!(
            updated["metadata"]["changed_fields"],
            serde_json::json!(["name", "description", "scopes", "attrs"])
        );
        assert_eq!(client_events[2]["before"]["enabled"], true);
        assert_eq!(client_events[2]["after"]["enabled"], false);
        assert_eq!(client_events[3]["before"]["enabled"], false);
        assert_eq!(client_events[3]["after"]["enabled"], true);
        assert!(client_events[4]["before"].is_null());
        assert!(client_events[4]["after"].is_null());
        assert_eq!(client_events[5]["before"]["name"], "Audit Client Updated");
        assert!(client_events[5]["after"].is_null());

        let serialized = serde_json::to_string(&client_events).expect("serialize events");
        for prohibited in [
            initial_hash,
            rotated_hash,
            "OAUTH_DESCRIPTION_SECRET",
            "OAUTH_ATTRS_SECRET",
            "OAUTH_UPDATED_DESCRIPTION_SECRET",
            "OAUTH_UPDATED_ATTRS_SECRET",
        ] {
            assert!(!serialized.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[tokio::test]
    async fn audit_api_keys_use_persisted_owners_and_route_owned_scopes() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "key-owner").await;
        let org = create_test_org(&svc, "key-org").await;
        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .expect("add membership");
        let sa = svc
            .create_service_account(
                "worker",
                Some("SA_DESCRIPTION_SECRET"),
                Some(&org.id),
                None,
                trusted_ctx(),
            )
            .await
            .expect("create service account");

        let user_hash = "USER_API_KEY_HASH_SECRET";
        let user_key = svc
            .create_user_api_key(
                &user.id,
                user_hash,
                "user-key",
                Some(serde_json::json!({ "secret": "API_KEY_ATTRS_SECRET" })),
                Some(&org.id),
                trusted_ctx(),
            )
            .await
            .expect("create user key");
        let sa_hash = "SERVICE_ACCOUNT_API_KEY_HASH_SECRET";
        let sa_key = svc
            .create_service_account_api_key(&sa.id, sa_hash, "sa-key", None, trusted_ctx())
            .await
            .expect("create service-account key");
        let unbound_hash = "UNBOUND_API_KEY_HASH_SECRET";
        let unbound_key = svc
            .create_user_api_key(
                &user.id,
                unbound_hash,
                "unbound-key",
                None,
                None,
                trusted_ctx(),
            )
            .await
            .expect("create unbound user key");

        let mut updated = user_key.clone();
        updated.attrs = serde_json::json!({ "secret": "UPDATED_API_KEY_ATTRS_SECRET" });
        svc.update_api_key(updated, trusted_ctx())
            .await
            .expect("update API key attrs");
        let oauth_context = TrustedAuditContext::organization(
            crate::ent::TrustedAuditActor::service("authorized-oauth-client"),
            TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None),
            Some(&org.id),
            None,
        )
        .expect("persisted organization context");
        svc.revoke_api_key(&user_key.id, oauth_context)
            .await
            .expect("OAuth revoke API key");
        svc.revoke_api_key(
            &unbound_key.id,
            TrustedAuditContext::application(
                crate::ent::TrustedAuditActor::service("authorized-oauth-client"),
                TrustedAuditRequest::from_http(
                    ulid::Ulid::generate().to_string(),
                    None,
                    None,
                    None,
                ),
            ),
        )
        .await
        .expect("OAuth revoke unbound API key");
        svc.delete_api_key(&sa_key.id, trusted_ctx())
            .await
            .expect("delete service-account key");

        let events = audit_payloads(&svc).await;
        let user_events = events_for_resource(&events, "api_key", &user_key.id);
        assert_eq!(user_events.len(), 3);
        assert_eq!(user_events[0]["action"], "api_key.created");
        assert_eq!(user_events[0]["scope"]["kind"], "control_plane");
        assert_eq!(user_events[0]["after"]["owner_type"], "user");
        assert_eq!(user_events[0]["after"]["owner_id"], user.id);
        assert_eq!(user_events[0]["after"]["organization_id"], org.id);
        assert_eq!(user_events[1]["action"], "api_key.updated");
        assert_eq!(
            user_events[1]["metadata"]["changed_fields"],
            serde_json::json!(["attrs"])
        );
        assert_eq!(user_events[2]["action"], "api_key.revoked");
        assert_eq!(user_events[2]["scope"]["kind"], "organization");
        assert_eq!(user_events[2]["scope"]["organization_id"], org.id);
        assert_eq!(user_events[2]["actor"]["type"], "service");
        assert_eq!(user_events[2]["actor"]["id"], "authorized-oauth-client");
        assert_eq!(user_events[2]["before"]["revoked"], false);
        assert_eq!(user_events[2]["after"]["revoked"], true);
        assert_eq!(user_events[2]["metadata"]["source"], "oauth_revoke");

        let sa_events = events_for_resource(&events, "api_key", &sa_key.id);
        assert_eq!(sa_events.len(), 2);
        assert_eq!(sa_events[0]["after"]["owner_type"], "service_account");
        assert_eq!(sa_events[0]["after"]["owner_id"], sa.id);
        assert_eq!(sa_events[0]["after"]["organization_id"], org.id);
        assert_eq!(sa_events[1]["action"], "api_key.deleted");
        assert_eq!(sa_events[1]["scope"]["kind"], "control_plane");

        let unbound_events = events_for_resource(&events, "api_key", &unbound_key.id);
        assert_eq!(unbound_events.len(), 2);
        assert_eq!(unbound_events[1]["action"], "api_key.revoked");
        assert_eq!(unbound_events[1]["scope"]["kind"], "application");
        assert!(unbound_events[1]["scope"]["organization_id"].is_null());
        assert_eq!(unbound_events[1]["metadata"]["source"], "oauth_revoke");

        let serialized = serde_json::to_string(&events).expect("serialize events");
        for prohibited in [
            user_hash,
            sa_hash,
            unbound_hash,
            "API_KEY_ATTRS_SECRET",
            "UPDATED_API_KEY_ATTRS_SECRET",
            "SA_DESCRIPTION_SECRET",
        ] {
            assert!(!serialized.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[tokio::test]
    async fn audit_admin_keys_and_service_accounts_use_safe_control_plane_snapshots() {
        let svc = test_service().await;
        let org = create_test_org(&svc, "admin-resources-org").await;
        let admin_hash = "ADMIN_KEY_HASH_SECRET";
        let admin_key = svc
            .create_admin_key(
                admin_hash,
                Some("operations".to_string()),
                vec!["users".to_string()],
                Some(vec!["internal".into()]),
                trusted_ctx(),
            )
            .await
            .expect("create admin key");
        let mut permissions_update = admin_key.clone();
        permissions_update.set_permissions(vec!["users".to_string(), "api_keys".to_string()]);
        permissions_update.allowed_listeners = None;
        svc.update_admin_key(permissions_update, trusted_ctx())
            .await
            .expect("update admin-key permissions");
        svc.revoke_admin_key(&admin_key.id, trusted_ctx())
            .await
            .expect("revoke admin key");
        svc.delete_admin_key(&admin_key.id, trusted_ctx())
            .await
            .expect("delete admin key");

        let account = svc
            .create_service_account(
                "worker",
                Some("SERVICE_ACCOUNT_DESCRIPTION_SECRET"),
                Some(&org.id),
                Some(&serde_json::json!({ "secret": "SERVICE_ACCOUNT_ATTRS_SECRET" })),
                trusted_ctx(),
            )
            .await
            .expect("create service account");
        let account = svc
            .update_service_account(
                &account.id,
                "worker-updated",
                Some("UPDATED_SERVICE_ACCOUNT_DESCRIPTION_SECRET"),
                Some(&serde_json::json!({ "secret": "UPDATED_SERVICE_ACCOUNT_ATTRS_SECRET" })),
                trusted_ctx(),
            )
            .await
            .expect("update service account");
        assert_eq!(account.org_id.as_deref(), Some(org.id.as_str()));
        svc.create_service_account_api_key(
            &account.id,
            "SERVICE_ACCOUNT_DELETE_KEY_HASH_SECRET",
            "worker-key",
            None,
            trusted_ctx(),
        )
        .await
        .expect("create account key");
        svc.delete_service_account(&account.id, trusted_ctx())
            .await
            .expect("delete service account");

        let events = audit_payloads(&svc).await;
        let admin_events = events_for_resource(&events, "admin_key", &admin_key.id);
        assert_eq!(admin_events.len(), 4);
        assert_eq!(admin_events[0]["action"], "admin_key.created");
        assert_eq!(
            admin_events[0]["after"]["permissions"],
            serde_json::json!(["users"])
        );
        assert_eq!(
            admin_events[0]["after"]["allowed_listeners"],
            serde_json::json!(["internal"])
        );
        assert_eq!(
            admin_events[1]["before"]["allowed_listeners"],
            serde_json::json!(["internal"])
        );
        assert!(admin_events[1]["after"]["allowed_listeners"].is_null());
        assert_eq!(
            admin_events[1]["metadata"]["changed_fields"],
            serde_json::json!(["permissions", "allowed_listeners"])
        );
        assert_eq!(admin_events[1]["action"], "admin_key.updated");
        assert_eq!(
            admin_events[1]["after"]["permissions"],
            serde_json::json!(["users", "api_keys"])
        );
        assert_eq!(admin_events[2]["action"], "admin_key.revoked");
        assert_eq!(admin_events[2]["before"]["revoked"], false);
        assert_eq!(admin_events[2]["after"]["revoked"], true);
        assert_eq!(admin_events[3]["action"], "admin_key.deleted");

        let account_events = events_for_resource(&events, "service_account", &account.id);
        assert_eq!(account_events.len(), 3);
        assert_eq!(account_events[0]["action"], "service_account.created");
        assert_eq!(account_events[0]["after"]["organization_id"], org.id);
        assert!(account_events[0]["after"].get("attrs").is_none());
        assert_eq!(account_events[1]["action"], "service_account.updated");
        assert_eq!(account_events[1]["before"]["name"], "worker");
        assert_eq!(account_events[1]["after"]["name"], "worker-updated");
        assert!(account_events[1]["before"].get("attrs").is_none());
        assert!(account_events[1]["after"].get("attrs").is_none());
        assert_eq!(
            account_events[1]["metadata"]["changed_fields"],
            serde_json::json!(["name", "description", "attrs"])
        );
        assert_eq!(account_events[2]["action"], "service_account.deleted");
        assert_eq!(account_events[2]["metadata"]["revoked_api_key_count"], 1);
        for event in admin_events.iter().chain(account_events.iter()) {
            assert_eq!(event["scope"]["kind"], "control_plane");
            assert_eq!(event["metadata"]["source"], "admin_api");
        }

        let serialized = serde_json::to_string(&events).expect("serialize events");
        for prohibited in [
            admin_hash,
            "SERVICE_ACCOUNT_DESCRIPTION_SECRET",
            "UPDATED_SERVICE_ACCOUNT_DESCRIPTION_SECRET",
            "SERVICE_ACCOUNT_ATTRS_SECRET",
            "UPDATED_SERVICE_ACCOUNT_ATTRS_SECRET",
            "SERVICE_ACCOUNT_DELETE_KEY_HASH_SECRET",
        ] {
            assert!(!serialized.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[tokio::test]
    async fn audit_a5_validation_failures_roll_back_every_resource_family() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "a5-rollback-owner").await;
        let baseline = audit_payloads(&svc).await.len();
        let invalid_context = || {
            TrustedAuditContext::admin_control_plane(
                TrustedAdminActor::admin("01JZ000000000000000000000A"),
                TrustedAuditRequest::from_http(
                    ulid::Ulid::generate().to_string(),
                    None,
                    None,
                    Some("x".repeat(513)),
                ),
            )
        };

        let client_id = format!("rollback-client-{}", ulid::Ulid::generate());
        assert!(
            svc.create_oauth_client(
                test_oauth_client(&client_id, Some("ROLLBACK_OAUTH_HASH_SECRET")),
                invalid_context(),
                oauth_client_requires_super_admin,
            )
            .await
            .expect_err("invalid OAuth event must roll back")
            .to_string()
            .contains("request.user_agent exceeds 512")
        );
        assert!(
            svc.get_oauth_client_by_client_id(&client_id)
                .await
                .expect("query OAuth client")
                .is_none()
        );

        assert!(
            svc.create_user_api_key(
                &user.id,
                "ROLLBACK_API_KEY_HASH_SECRET",
                "rollback-key",
                None,
                None,
                invalid_context(),
            )
            .await
            .expect_err("invalid API-key event must roll back")
            .to_string()
            .contains("request.user_agent exceeds 512")
        );
        assert!(
            svc.get_api_key_by_hash("ROLLBACK_API_KEY_HASH_SECRET")
                .await
                .expect("query API key")
                .is_none()
        );

        assert!(
            svc.create_admin_key(
                "ROLLBACK_ADMIN_KEY_HASH_SECRET",
                None,
                vec!["users".to_string()],
                None,
                invalid_context(),
            )
            .await
            .expect_err("invalid admin-key event must roll back")
            .to_string()
            .contains("request.user_agent exceeds 512")
        );
        assert!(
            svc.get_admin_key_by_hash("ROLLBACK_ADMIN_KEY_HASH_SECRET")
                .await
                .expect("query admin key")
                .is_none()
        );

        assert!(
            svc.create_service_account(
                "rollback-service-account",
                None,
                None,
                None,
                invalid_context(),
            )
            .await
            .expect_err("invalid service-account event must roll back")
            .to_string()
            .contains("request.user_agent exceeds 512")
        );
        assert!(
            svc.page_service_accounts(&crate::ent::SearchPage {
                query: Some("rollback-service-account"),
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("query service accounts")
            .is_empty()
        );
        assert_eq!(audit_payloads(&svc).await.len(), baseline);
    }

    #[tokio::test]
    async fn audit_a6_admin_contract_covers_every_resource_family_and_row_identity() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "a6-admin-owner").await;
        let org = create_test_org(&svc, "a6-admin-org").await;
        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .expect("add organization member");

        let client_id = format!("a6-client-{}", ulid::Ulid::generate());
        svc.create_oauth_client(
            test_oauth_client(&client_id, Some("A6_OAUTH_HASH_SECRET")),
            trusted_ctx(),
            oauth_client_requires_super_admin,
        )
        .await
        .expect("create OAuth client");
        svc.create_user_api_key(
            &user.id,
            "A6_API_KEY_HASH_SECRET",
            "a6-user-key",
            None,
            Some(&org.id),
            trusted_ctx(),
        )
        .await
        .expect("create API key");
        svc.create_admin_key(
            "A6_ADMIN_KEY_HASH_SECRET",
            Some("a6-admin-key".to_string()),
            vec!["users".to_string()],
            None,
            trusted_ctx(),
        )
        .await
        .expect("create admin key");
        svc.create_service_account("a6-worker", None, Some(&org.id), None, trusted_ctx())
            .await
            .expect("create service account");

        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT event_id, payload, operation_id FROM outbox_events ORDER BY seq",
        )
        .fetch_all(&svc.pool)
        .await
        .expect("read outbox rows");
        assert_eq!(
            rows.len(),
            7,
            "the seven admin mutations must emit one event each and no target-scope duplicate"
        );

        let mut event_ids = std::collections::HashSet::new();
        for (row_event_id, payload, row_operation_id) in &rows {
            let event: JsonValue = serde_json::from_str(payload).expect("valid audit JSON");
            assert_eq!(event["metadata"]["source"], "admin_api");
            assert_eq!(event["scope"]["kind"], "control_plane");
            assert!(event["scope"]["organization_id"].is_null());
            assert_eq!(event["event_id"].as_str(), Some(row_event_id.as_str()));
            assert!(event["operation_id"].is_null());
            assert!(row_operation_id.is_none());
            assert!(event_ids.insert(row_event_id), "duplicate event_id");
        }

        let invalid_context = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(
                ulid::Ulid::generate().to_string(),
                None,
                None,
                Some("x".repeat(513)),
            ),
        );
        assert!(
            svc.create_service_account("a6-rolled-back", None, None, None, invalid_context)
                .await
                .expect_err("invalid event must roll back its business mutation")
                .to_string()
                .contains("request.user_agent exceeds 512")
        );
        assert!(
            svc.page_service_accounts(&crate::ent::SearchPage {
                query: Some("a6-rolled-back"),
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("query rolled-back service account")
            .is_empty()
        );
        assert_eq!(audit_payloads(&svc).await.len(), 7);
    }

    #[tokio::test]
    async fn delete_user_revokes_owned_keys_in_the_same_transaction() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "alice").await;
        svc.create_user_api_key(&user.id, "hash-a", "a", None, None, trusted_ctx())
            .await
            .unwrap();
        svc.create_user_api_key(&user.id, "hash-b", "b", None, None, trusted_ctx())
            .await
            .unwrap();

        let mut hashes = svc
            .delete_user(&user.id, trusted_ctx())
            .await
            .expect("delete user");
        hashes.sort();

        assert_eq!(hashes, vec!["hash-a".to_string(), "hash-b".to_string()]);
        // The rows survive the cascade orphaned — but revoked, so they no
        // longer authenticate.
        assert_key_revoked(&svc, "hash-a", true).await;
        assert_key_revoked(&svc, "hash-b", true).await;
    }

    #[tokio::test]
    async fn membership_removal_revokes_only_org_bound_keys() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "alice").await;
        let org = create_test_org(&svc, "acme").await;
        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .unwrap();
        svc.create_user_api_key(
            &user.id,
            "hash-bound",
            "bound",
            None,
            Some(&org.id),
            trusted_ctx(),
        )
        .await
        .unwrap();
        svc.create_user_api_key(
            &user.id,
            "hash-unbound",
            "unbound",
            None,
            None,
            trusted_ctx(),
        )
        .await
        .unwrap();

        let hashes = svc
            .remove_user_from_organization(&user.id, &org.id, trusted_ctx())
            .await
            .expect("remove membership");

        assert_eq!(hashes, vec!["hash-bound".to_string()]);
        assert_key_revoked(&svc, "hash-bound", true).await;
        assert_key_revoked(&svc, "hash-unbound", false).await;
        assert!(
            svc.get_user_organization(&user.id, &org.id)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn org_delete_revokes_bound_user_keys_and_service_account_keys() {
        let svc = test_service().await;
        let user = create_test_user(&svc, "alice").await;
        let org = create_test_org(&svc, "acme").await;
        svc.add_user_to_organization(
            &user.id,
            &org.id,
            "member",
            OrganizationMembershipMutation::Create,
            trusted_ctx(),
        )
        .await
        .unwrap();
        svc.create_user_api_key(
            &user.id,
            "hash-bound",
            "bound",
            None,
            Some(&org.id),
            trusted_ctx(),
        )
        .await
        .unwrap();
        svc.create_user_api_key(
            &user.id,
            "hash-unbound",
            "unbound",
            None,
            None,
            trusted_ctx(),
        )
        .await
        .unwrap();
        let sa = svc
            .create_service_account("worker", None, Some(&org.id), None, trusted_ctx())
            .await
            .unwrap();
        svc.create_service_account_api_key(&sa.id, "hash-sa", "sa-key", None, trusted_ctx())
            .await
            .unwrap();

        let mut hashes = svc
            .delete_organization(&org.id, trusted_ctx())
            .await
            .expect("delete org");
        hashes.sort();

        assert_eq!(
            hashes,
            vec!["hash-bound".to_string(), "hash-sa".to_string()]
        );
        assert_key_revoked(&svc, "hash-bound", true).await;
        assert_key_revoked(&svc, "hash-sa", true).await;
        assert_key_revoked(&svc, "hash-unbound", false).await;
    }

    #[tokio::test]
    async fn service_account_delete_revokes_its_keys() {
        let svc = test_service().await;
        let sa = svc
            .create_service_account("worker", None, None, None, trusted_ctx())
            .await
            .unwrap();
        svc.create_service_account_api_key(&sa.id, "hash-sa", "sa-key", None, trusted_ctx())
            .await
            .unwrap();

        let hashes = svc
            .delete_service_account(&sa.id, trusted_ctx())
            .await
            .expect("delete service account");

        assert_eq!(hashes, vec!["hash-sa".to_string()]);
        assert_key_revoked(&svc, "hash-sa", true).await;
    }
}

// ── Integration tests ──────────────────────────────────────────────────────────
//
// These tests require a live PostgreSQL database. Skip them in CI environments
// that lack one, or run them explicitly:
//
//   cargo test -p db --features postgres -- --ignored
//
// The tests use a unique `request_id` per invocation (ULID) as an isolation key
// so they can run against a shared database without interfering with each other.
#[cfg(all(test, feature = "postgres"))]
mod tests {
    use super::*;
    use crate::db::DbStore;
    use crate::ent::{
        CredentialType, Profile, TrustedAdminActor, TrustedAuditBoundary, TrustedAuditContext,
        TrustedAuditRequest, TrustedBackgroundActor,
    };

    // Configuration kinds are shared identities, so independent tests must not race each other's CAS writes.
    static CONFIG_DOCUMENT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn test_service() -> Service {
        dotenvy::dotenv().ok();
        let url = std::env::var("TEST_DATABASE_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .expect("TEST_DATABASE_URL or DATABASE_URL must be set for postgres tests");
        let service = init(&url).await.expect("DB init failed");
        service.migrate().await.expect("migrations apply");
        service
    }

    async fn count_outbox_by_request_id(svc: &Service, req_id: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outbox_events
             WHERE payload::jsonb -> 'request' ->> 'request_id' = $1",
        )
        .bind(req_id)
        .fetch_one(&svc.pool)
        .await
        .unwrap_or(0)
    }

    fn admin_context(request_id: String) -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(request_id, None, None, None),
        )
    }

    fn unique_email() -> String {
        format!("test-{}@example.com", ulid::Ulid::generate())
    }

    fn unique_nick() -> String {
        ulid::Ulid::generate().to_string()
    }

    /// A valid 254-octet address, unique per call so repeated runs against a
    /// shared PostgreSQL database do not collide.
    fn email_254() -> String {
        format!(
            "{}@{}.{}.{}.{}",
            ulid::Ulid::generate().to_string().to_lowercase(),
            "b".repeat(63),
            "c".repeat(63),
            "e".repeat(63),
            "f".repeat(35)
        )
    }

    fn nickname_254() -> String {
        format!(
            "{}{}",
            "n".repeat(228),
            ulid::Ulid::generate().to_string().to_lowercase()
        )
    }

    async fn create_identity(svc: &Service, email: &str, nickname: &str) -> Result<User> {
        svc.create_user(
            Profile::new(email.to_string(), nickname.to_string()),
            CredentialType::Password,
            "test-password-hash",
            None,
            admin_context(ulid::Ulid::generate().to_string()),
        )
        .await
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn user_pages_walk_ids_backwards_with_an_optional_organization() {
        let svc = test_service().await;
        let mut members = Vec::new();
        for _ in 0..3 {
            members.push(
                create_identity(&svc, &unique_email(), &unique_nick())
                    .await
                    .unwrap()
                    .id,
            );
        }
        members.sort_unstable_by(|left, right| right.cmp(left));
        let org = svc
            .create_organization(
                &format!("keyset-{}", ulid::Ulid::generate()),
                None,
                None,
                admin_context(ulid::Ulid::generate().to_string()),
            )
            .await
            .unwrap();
        for member in &members {
            svc.add_user_to_organization(
                member,
                &org.id,
                "member",
                OrganizationMembershipMutation::Create,
                admin_context(ulid::Ulid::generate().to_string()),
            )
            .await
            .unwrap();
        }
        let ids = |page: Vec<User>| page.into_iter().map(|user| user.id).collect::<Vec<_>>();

        assert_eq!(
            ids(svc.users_before(Some(&org.id), None, 2).await.unwrap()),
            members[..2]
        );
        assert_eq!(
            ids(svc
                .users_before(Some(&org.id), Some(&members[1]), 2)
                .await
                .unwrap()),
            members[2..]
        );
        let page = ids(svc.users_before(None, Some(&members[0]), 20).await.unwrap());
        assert!(page.windows(2).all(|pair| pair[0] > pair[1]));
        assert!(page.iter().all(|id| id < &members[0]));
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn email_column_accepts_254_characters_and_rejects_more() {
        let svc = test_service().await;
        let accepted = email_254();
        let user = create_identity(&svc, &accepted, &unique_nick())
            .await
            .expect("254-octet email");
        assert_eq!(user.email, accepted);

        let rejected = format!("{accepted}d");
        assert_eq!(rejected.len(), 255);
        let error = create_identity(&svc, &rejected, &unique_nick())
            .await
            .expect_err("255-octet email");
        assert!(error.to_string().contains("254"), "{error}");
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn nickname_column_accepts_254_characters_and_rejects_more() {
        let svc = test_service().await;

        // Callers that omit the nickname default it to the email.
        let email = email_254();
        let user = create_identity(&svc, &email, &email)
            .await
            .expect("default nickname at 254 octets");
        assert_eq!(user.nickname, email);

        let at_limit = nickname_254();
        let user = create_identity(&svc, &unique_email(), &at_limit)
            .await
            .expect("explicit 254-octet nickname");
        assert_eq!(user.nickname, at_limit);

        let error = create_identity(&svc, &unique_email(), &format!("{at_limit}n"))
            .await
            .expect_err("255-octet nickname");
        assert!(error.to_string().contains("nickname"), "{error}");
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn api_key_user_lookup_keeps_revoked_ownership_and_excludes_service_accounts() {
        let svc = test_service().await;
        let context = admin_context(ulid::Ulid::generate().to_string());
        let user = svc
            .create_user(
                Profile::new(unique_email(), unique_nick()),
                CredentialType::Password,
                "test-password-hash",
                None,
                context.clone(),
            )
            .await
            .unwrap();
        let key = svc
            .create_user_api_key(
                &user.id,
                &ulid::Ulid::generate().to_string(),
                "User",
                None,
                None,
                context.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            svc.get_api_key_user_id(&key.id).await.unwrap().as_deref(),
            Some(user.id.as_str())
        );
        svc.revoke_api_key(&key.id, context.clone()).await.unwrap();
        assert_eq!(
            svc.get_api_key_user_id(&key.id).await.unwrap().as_deref(),
            Some(user.id.as_str())
        );
        let account = svc
            .create_service_account("Worker", None, None, None, context.clone())
            .await
            .unwrap();
        let service_key = svc
            .create_service_account_api_key(
                &account.id,
                &ulid::Ulid::generate().to_string(),
                "Worker",
                None,
                context,
            )
            .await
            .unwrap();
        assert!(
            svc.get_api_key_user_id(&service_key.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            svc.get_api_key_user_id(&ulid::Ulid::generate().to_string())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn concurrent_config_document_saves_have_one_winner() {
        let _guard = CONFIG_DOCUMENT_LOCK.lock().await;
        let svc = test_service().await;
        let kind = ConfigKind::Gateway;
        let previous = svc.get_active_config_document(kind).await.unwrap();
        let initial = svc
            .save_config_document(
                kind,
                ulid::Ulid::generate().to_string(),
                previous.map(|document| document.revision),
                ConfigSource::AdminApi,
                admin_context(ulid::Ulid::generate().to_string()),
            )
            .await
            .unwrap();
        let ConfigSaveOutcome::Saved(initial) = initial else {
            panic!("initial configuration must be saved");
        };
        let request_ids = [
            ulid::Ulid::generate().to_string(),
            ulid::Ulid::generate().to_string(),
        ];
        let (first, second) = tokio::join!(
            svc.save_config_document(
                kind,
                "first contender".to_string(),
                Some(initial.revision.clone()),
                ConfigSource::AdminApi,
                admin_context(request_ids[0].clone())
            ),
            svc.save_config_document(
                kind,
                "second contender".to_string(),
                Some(initial.revision),
                ConfigSource::AdminApi,
                admin_context(request_ids[1].clone())
            ),
        );
        let (saved, conflict) = match (first.unwrap(), second.unwrap()) {
            (
                ConfigSaveOutcome::Saved(saved),
                ConfigSaveOutcome::Conflict {
                    current: Some(current),
                },
            )
            | (
                ConfigSaveOutcome::Conflict {
                    current: Some(current),
                },
                ConfigSaveOutcome::Saved(saved),
            ) => (saved, current),
            other => panic!("expected exactly one saved version and one conflict, got {other:?}"),
        };
        assert_eq!(saved.version, initial.version + 1);
        assert_eq!(conflict.id, saved.id);
        assert_eq!(
            svc.get_active_config_document(kind)
                .await
                .unwrap()
                .unwrap()
                .id,
            saved.id
        );
        assert_eq!(
            count_outbox_by_request_id(&svc, &request_ids[0]).await
                + count_outbox_by_request_id(&svc, &request_ids[1]).await,
            1,
        );
    }

    async fn insert_outbox_relay_event(svc: &Service, request_id: &str) -> String {
        svc.create_user(
            Profile::new(unique_email(), unique_nick()),
            CredentialType::Password,
            "POSTGRES_RELAY_TEST_PASSWORD_HASH",
            None,
            admin_context(request_id.to_string()),
        )
        .await
        .expect("create relay test event");

        sqlx::query_scalar(
            "SELECT event_id FROM outbox_events
             WHERE payload::jsonb -> 'request' ->> 'request_id' = $1
             ORDER BY seq DESC
             LIMIT 1",
        )
        .bind(request_id)
        .fetch_one(&svc.pool)
        .await
        .expect("read relay test event id")
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn config_notifications_are_delivered_only_for_committed_saved_versions() {
        let _guard = CONFIG_DOCUMENT_LOCK.lock().await;
        use std::time::Duration;
        let svc = test_service().await;
        let mut listener = svc.config_listener().await.unwrap();
        let kind = ConfigKind::Gateway;
        let current = svc.get_active_config_document(kind).await.unwrap();
        let content = ulid::Ulid::generate().to_string();
        let revision = config_revision(&content);
        let payload = format!("gateway:{revision}");
        let outcome = svc
            .save_config_document(
                kind,
                content.clone(),
                current.map(|document| document.revision),
                ConfigSource::AdminApi,
                admin_context(ulid::Ulid::generate().to_string()),
            )
            .await
            .unwrap();
        assert!(matches!(outcome, ConfigSaveOutcome::Saved(_)));
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let notification = listener.recv().await.unwrap();
                if notification.payload() == payload {
                    assert_eq!(notification.channel(), crate::CONFIG_CHANNEL);
                    break;
                }
            }
        })
        .await
        .expect("committed save must notify the listener");

        let unchanged = svc
            .save_config_document(
                kind,
                content,
                Some(revision.clone()),
                ConfigSource::AdminApi,
                admin_context(ulid::Ulid::generate().to_string()),
            )
            .await
            .unwrap();
        assert!(matches!(unchanged, ConfigSaveOutcome::Unchanged(_)));
        let rejected_content = ulid::Ulid::generate().to_string();
        let rejected_payload = format!("gateway:{}", config_revision(&rejected_content));
        let conflict = svc
            .save_config_document(
                kind,
                rejected_content.clone(),
                Some("stale".to_string()),
                ConfigSource::AdminApi,
                admin_context(ulid::Ulid::generate().to_string()),
            )
            .await
            .unwrap();
        assert!(matches!(conflict, ConfigSaveOutcome::Conflict { .. }));
        let invalid = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http("", None, None, None),
        );
        assert!(
            svc.save_config_document(
                kind,
                rejected_content,
                Some(revision),
                ConfigSource::AdminApi,
                invalid
            )
            .await
            .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(200), async {
                loop {
                    let notification = listener.recv().await.unwrap();
                    if notification.payload() == payload
                        || notification.payload() == rejected_payload
                    {
                        break;
                    }
                }
            })
            .await
            .is_err(),
            "unchanged, conflicting, and rolled-back saves must not notify"
        );
    }

    // ── Atomicity ────────────────────────────────────────────────────────────

    /// A rolled-back transaction must not leave any outbox row behind.
    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn rollback_leaves_no_audit_outbox_row() {
        let svc = test_service().await;

        let email = unique_email();
        let req_ok = ulid::Ulid::generate().to_string();
        let req_fail = ulid::Ulid::generate().to_string();

        // First create succeeds — establishes the email that will trigger a constraint violation.
        let ctx_ok = admin_context(req_ok.clone());
        let password_secret = "POSTGRES_CREATE_PASSWORD_SECRET";
        let nickname = unique_nick();
        svc.create_user(
            Profile::new(email.clone(), nickname.clone()),
            CredentialType::Password,
            password_secret,
            None,
            ctx_ok,
        )
        .await
        .expect("first create should succeed");

        let payload: String = sqlx::query_scalar(
            "SELECT payload FROM outbox_events
             WHERE payload::jsonb -> 'request' ->> 'request_id' = $1",
        )
        .bind(&req_ok)
        .fetch_one(&svc.pool)
        .await
        .expect("read successful create event");
        let event: JsonValue = serde_json::from_str(&payload).expect("valid audit payload");
        assert_eq!(event["action"], "user.created");
        assert_eq!(event["scope"]["kind"], "control_plane");
        assert_eq!(event["actor"]["type"], "admin");
        // Emails and nicknames are stored canonical (lowercase).
        assert_eq!(
            event["after"],
            serde_json::json!({
                "email": email.to_lowercase(),
                "nickname": nickname.to_lowercase(),
            })
        );
        assert_eq!(event["metadata"]["source"], "admin_api");
        assert!(!payload.contains(password_secret));

        // Second create with the same email — unique constraint fires, tx rolls back.
        let ctx_fail = admin_context(req_fail.clone());
        let result = svc
            .create_user(
                Profile::new(email.clone(), unique_nick()),
                CredentialType::Password,
                "pw",
                None,
                ctx_fail,
            )
            .await;
        assert!(result.is_err(), "duplicate email should fail");

        // The failed transaction must have written zero outbox rows.
        let count = count_outbox_by_request_id(&svc, &req_fail).await;
        assert_eq!(count, 0, "rolled-back tx must not leak an outbox row");
    }

    /// `create_super_admin_user` writes exactly two events (user + super_admin)
    /// inside a single transaction.
    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn super_admin_create_writes_two_audit_outbox_rows() {
        let svc = test_service().await;

        let actor_id = format!("bootstrap-test:{}", ulid::Ulid::generate());
        let ctx = TrustedAuditContext::background(
            TrustedAuditBoundary::control_plane(),
            TrustedBackgroundActor::system(Some(actor_id.clone())),
        );

        let password_secret = "POSTGRES_BOOTSTRAP_PASSWORD_SECRET";
        svc.create_super_admin_user(
            Profile::new(unique_email(), unique_nick()),
            CredentialType::Password,
            password_secret,
            ctx,
        )
        .await
        .expect("super_admin create should succeed");

        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outbox_events
             WHERE payload::jsonb -> 'actor' ->> 'id' = $1",
        )
        .bind(&actor_id)
        .fetch_one(&svc.pool)
        .await
        .expect("count bootstrap events");
        assert_eq!(
            count, 2,
            "create_super_admin_user must write exactly 2 outbox rows"
        );

        let payloads: Vec<String> = sqlx::query_scalar(
            "SELECT payload FROM outbox_events
             WHERE payload::jsonb -> 'actor' ->> 'id' = $1
             ORDER BY seq",
        )
        .bind(&actor_id)
        .fetch_all(&svc.pool)
        .await
        .expect("read bootstrap events");
        let events: Vec<JsonValue> = payloads
            .iter()
            .map(|payload| serde_json::from_str(payload).expect("valid bootstrap payload"))
            .collect();
        assert_ne!(events[0]["event_id"], events[1]["event_id"]);
        assert_eq!(events[0]["occurred_at"], events[1]["occurred_at"]);
        assert!(
            events
                .iter()
                .all(|event| event["scope"]["kind"] == "control_plane")
        );
        assert!(events.iter().any(|event| event["action"] == "user.created"));
        assert!(
            events
                .iter()
                .any(|event| event["action"] == "super_admin.granted")
        );
        assert!(
            payloads
                .iter()
                .all(|payload| !payload.contains(password_secret))
        );
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn audit_validation_failure_rolls_back_postgres_business_mutation() {
        let svc = test_service().await;
        let request_id = ulid::Ulid::generate().to_string();
        let context = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(request_id.clone(), None, None, Some("x".repeat(513))),
        );
        let email = unique_email();

        let result = svc
            .create_user(
                Profile::new(email.clone(), unique_nick()),
                CredentialType::Password,
                "POSTGRES_ROLLBACK_PASSWORD_SECRET",
                None,
                context,
            )
            .await;
        assert!(
            result
                .expect_err("invalid event must fail")
                .to_string()
                .contains("request.user_agent exceeds 512")
        );
        assert!(
            svc.get_user_by_email(&email)
                .await
                .expect("query user")
                .is_none()
        );
        assert_eq!(count_outbox_by_request_id(&svc, &request_id).await, 0);
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn audit_a5_postgres_producers_use_outbox_semantics_and_exclude_secrets() {
        let svc = test_service().await;
        let request_id = ulid::Ulid::generate().to_string();
        let context = admin_context(request_id.clone());
        let client_id = format!("audit-client-{}", ulid::Ulid::generate());
        // Secret hashes are unique columns: fresh ones keep the test rerunnable
        // on the same database.
        let oauth_hash = format!("POSTGRES_OAUTH_SECRET_HASH_{}", ulid::Ulid::generate());
        let rotated_hash = format!(
            "POSTGRES_ROTATED_OAUTH_SECRET_HASH_{}",
            ulid::Ulid::generate()
        );
        let mut client = OAuthClient::new(
            client_id.clone(),
            Some(oauth_hash.clone()),
            "Postgres Audit Client".to_string(),
            Some("POSTGRES_OAUTH_DESCRIPTION_SECRET".to_string()),
            "client_secret_basic".to_string(),
            vec!["client_credentials".to_string()],
            vec!["code".to_string()],
            vec!["https://client.example/callback".to_string()],
            vec!["openid".to_string()],
            vec!["gateway".to_string()],
            serde_json::json!({ "secret": "POSTGRES_OAUTH_ATTRS_SECRET" }),
        );
        client = svc
            .create_oauth_client(client, context.clone(), oauth_client_requires_super_admin)
            .await
            .expect("create OAuth client");
        client.name = "Postgres Audit Client Updated".to_string();
        svc.update_oauth_client(client, context.clone(), oauth_client_requires_super_admin)
            .await
            .expect("update OAuth client");
        svc.set_oauth_client_enabled(
            &client_id,
            false,
            context.clone(),
            oauth_client_requires_super_admin,
        )
        .await
        .expect("disable OAuth client");
        svc.update_oauth_client_secret_hash(
            &client_id,
            Some(&rotated_hash),
            context.clone(),
            oauth_client_requires_super_admin,
        )
        .await
        .expect("rotate OAuth secret");

        let user = svc
            .create_user(
                Profile::new(unique_email(), unique_nick()),
                CredentialType::Password,
                "POSTGRES_A5_USER_PASSWORD_HASH",
                None,
                context.clone(),
            )
            .await
            .expect("create key owner");
        let api_hash = format!("POSTGRES_API_KEY_HASH_{}", ulid::Ulid::generate());
        let api_key = svc
            .create_user_api_key(
                &user.id,
                &api_hash,
                "postgres-key",
                Some(serde_json::json!({ "secret": "POSTGRES_API_ATTRS_SECRET" })),
                None,
                context.clone(),
            )
            .await
            .expect("create API key");
        let mut changed_key = api_key.clone();
        changed_key.attrs = serde_json::json!({ "secret": "POSTGRES_UPDATED_API_ATTRS_SECRET" });
        svc.update_api_key(changed_key, context.clone())
            .await
            .expect("update API key");
        svc.revoke_api_key(&api_key.id, context.clone())
            .await
            .expect("revoke API key");

        let admin_hash = format!("POSTGRES_ADMIN_KEY_HASH_{}", ulid::Ulid::generate());
        let admin_key = svc
            .create_admin_key(
                &admin_hash,
                Some("postgres-admin".to_string()),
                vec!["users".to_string()],
                Some(vec!["internal".into()]),
                context.clone(),
            )
            .await
            .expect("create admin key");
        let mut changed_admin_key = admin_key.clone();
        changed_admin_key.set_permissions(vec!["users".to_string(), "api_keys".to_string()]);
        changed_admin_key.allowed_listeners = None;
        svc.update_admin_key(changed_admin_key, context.clone())
            .await
            .expect("update admin key");
        svc.revoke_admin_key(&admin_key.id, context.clone())
            .await
            .expect("revoke admin key");

        let account = svc
            .create_service_account(
                "postgres-audit-worker",
                Some("POSTGRES_SERVICE_ACCOUNT_DESCRIPTION_SECRET"),
                None,
                Some(&serde_json::json!({ "secret": "POSTGRES_SERVICE_ACCOUNT_ATTRS_SECRET" })),
                context.clone(),
            )
            .await
            .expect("create service account");
        svc.update_service_account(
            &account.id,
            "postgres-audit-worker-updated",
            Some("POSTGRES_UPDATED_SERVICE_ACCOUNT_DESCRIPTION_SECRET"),
            Some(&serde_json::json!({ "secret": "POSTGRES_UPDATED_SERVICE_ACCOUNT_ATTRS_SECRET" })),
            context.clone(),
        )
        .await
        .expect("update service account");

        let payloads: Vec<String> = sqlx::query_scalar(
            "SELECT payload FROM outbox_events
             WHERE payload::jsonb -> 'request' ->> 'request_id' = $1
             ORDER BY seq",
        )
        .bind(&request_id)
        .fetch_all(&svc.pool)
        .await
        .expect("read A5 payloads");
        let events: Vec<JsonValue> = payloads
            .iter()
            .map(|payload| serde_json::from_str(payload).expect("valid A5 payload"))
            .collect();
        let admin_events = events
            .iter()
            .filter(|event| event["resource"]["id"] == admin_key.id)
            .collect::<Vec<_>>();
        assert_eq!(
            admin_events[0]["after"]["allowed_listeners"],
            serde_json::json!(["internal"])
        );
        assert!(admin_events[1]["after"]["allowed_listeners"].is_null());
        assert_eq!(
            admin_events[1]["metadata"]["changed_fields"],
            serde_json::json!(["permissions", "allowed_listeners"])
        );
        for action in [
            "oauth_client.created",
            "oauth_client.updated",
            "oauth_client.disabled",
            "oauth_client.secret_rotated",
            "api_key.created",
            "api_key.updated",
            "api_key.revoked",
            "admin_key.created",
            "admin_key.updated",
            "admin_key.revoked",
            "service_account.created",
            "service_account.updated",
        ] {
            assert!(
                events.iter().any(|event| event["action"] == action),
                "missing action {action}"
            );
        }
        assert!(events.iter().all(|event| {
            !matches!(
                event["resource"]["type"].as_str(),
                Some("oauth_client" | "api_key" | "admin_key" | "service_account")
            ) || event["scope"]["kind"] == "control_plane"
        }));
        let serialized = payloads.join("\n");
        for prohibited in [
            oauth_hash.as_str(),
            rotated_hash.as_str(),
            api_hash.as_str(),
            admin_hash.as_str(),
            "POSTGRES_OAUTH_DESCRIPTION_SECRET",
            "POSTGRES_OAUTH_ATTRS_SECRET",
            "POSTGRES_API_ATTRS_SECRET",
            "POSTGRES_UPDATED_API_ATTRS_SECRET",
            "POSTGRES_SERVICE_ACCOUNT_DESCRIPTION_SECRET",
            "POSTGRES_UPDATED_SERVICE_ACCOUNT_DESCRIPTION_SECRET",
            "POSTGRES_SERVICE_ACCOUNT_ATTRS_SECRET",
            "POSTGRES_UPDATED_SERVICE_ACCOUNT_ATTRS_SECRET",
        ] {
            assert!(!serialized.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn audit_a5_postgres_invalid_event_rolls_back_secret_creating_mutation() {
        let svc = test_service().await;
        let request_id = ulid::Ulid::generate().to_string();
        let client_id = format!("rollback-client-{}", ulid::Ulid::generate());
        let context = TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            TrustedAuditRequest::from_http(request_id.clone(), None, None, Some("x".repeat(513))),
        );
        let client = OAuthClient::new(
            client_id.clone(),
            Some("POSTGRES_ROLLBACK_OAUTH_HASH_SECRET".to_string()),
            "Rollback Client".to_string(),
            None,
            "client_secret_basic".to_string(),
            vec!["client_credentials".to_string()],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec!["gateway".to_string()],
            serde_json::json!({}),
        );

        assert!(
            svc.create_oauth_client(client, context, oauth_client_requires_super_admin)
                .await
                .is_err()
        );
        assert!(
            svc.get_oauth_client_by_client_id(&client_id)
                .await
                .expect("query rolled-back client")
                .is_none()
        );
        assert_eq!(count_outbox_by_request_id(&svc, &request_id).await, 0);
    }

    // ── Relay claim / publish / mark cycle ───────────────────────────────────

    /// A claimed row is absent from subsequent claims after `commit_published`.
    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn relay_claim_publish_mark_cycle() {
        let _guard = crate::OUTBOX_CLAIM_LOCK.lock().await;
        let svc = test_service().await;

        let req_id = ulid::Ulid::generate().to_string();
        let event_id = insert_outbox_relay_event(&svc, &req_id).await;

        // Claim with a limit large enough to swallow any backlog left behind by
        // the insert-only tests — our row must be present.
        let claim = svc
            .claim_unpublished_outbox_events(100_000)
            .await
            .expect("first claim failed");
        assert!(
            claim.rows().iter().any(|row| row.event_id == event_id),
            "the outbox row written above must appear in the claim"
        );

        // Mark all claimed rows as published.
        claim
            .commit_published()
            .await
            .expect("commit_published failed");

        // A fresh claim must not return the same row (published_at IS NOW set).
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outbox_events
             WHERE event_id = $1 AND published_at IS NULL",
        )
        .bind(&event_id)
        .fetch_one(&svc.pool)
        .await
        .unwrap_or(0);
        assert_eq!(
            count, 0,
            "after commit_published the row must not be in the unpublished set"
        );
    }

    /// Two concurrent open claims must not overlap — `FOR UPDATE SKIP LOCKED`
    /// ensures each relay node claims a disjoint set of rows.
    #[tokio::test]
    #[ignore = "requires postgres (run with: cargo test -p db --features postgres -- --ignored)"]
    async fn concurrent_claims_are_disjoint() {
        let _guard = crate::OUTBOX_CLAIM_LOCK.lock().await;
        let svc = test_service().await;

        // Insert 4 unpublished raw outbox rows.
        for _ in 0..4 {
            insert_outbox_relay_event(&svc, &ulid::Ulid::generate().to_string()).await;
        }

        // Open claim1 (limit 2) — keeps its transaction open.
        let claim1 = svc
            .claim_unpublished_outbox_events(2)
            .await
            .expect("claim1 failed");
        // Open claim2 (limit 2) — must skip rows locked by claim1.
        let claim2 = svc
            .claim_unpublished_outbox_events(2)
            .await
            .expect("claim2 failed");

        let seqs1: std::collections::HashSet<i64> = claim1.rows().iter().map(|r| r.seq).collect();
        let seqs2: std::collections::HashSet<i64> = claim2.rows().iter().map(|r| r.seq).collect();

        let overlap: Vec<_> = seqs1.intersection(&seqs2).collect();
        assert!(
            overlap.is_empty(),
            "concurrent claims must not claim the same rows; overlap: {:?}",
            overlap
        );

        // Clean up: mark both batches published so they don't linger.
        claim1.commit_published().await.ok();
        claim2.commit_published().await.ok();
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod pool_stats_tests {
    use std::time::Duration;

    #[tokio::test]
    async fn pool_samples_follow_acquisition_and_release() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(3)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let service = super::Service::new(pool.clone());
        let connection = pool.acquire().await.unwrap();
        let busy = service.pool_stats();
        assert_eq!(busy.max, 3);
        assert_eq!(busy.in_use, 1);
        drop(connection);
        // sqlx hands a dropped connection back from a task it spawns, so the
        // sample only settles a few scheduler turns later. Wait for the settled
        // state instead of reading it straight after the drop.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while service.pool_stats().in_use != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the released connection is still reported in use: {:?}",
                service.pool_stats()
            );
            tokio::task::yield_now().await;
        }
        let stats = service.pool_stats();
        assert!(stats.idle + stats.in_use <= stats.max);
    }
}

#[cfg(test)]
mod pool_settings_tests {
    #[test]
    fn pool_size_defaults_and_invalid_values_are_not_silently_ignored() {
        const CHILD: &str = "STARGATE_TEST_DB_POOL_SIZE";
        if let Ok(expected) = std::env::var(CHILD) {
            match super::pool_max_connections() {
                Ok(actual) => assert_eq!(actual.to_string(), expected),
                Err(error) => {
                    assert_eq!(expected, "error");
                    assert!(error.to_string().contains("DB_POOL_MAX"));
                }
            }
            return;
        }
        for (value, expected) in [
            (None, "20"),
            (Some("3"), "3"),
            (Some("0"), "error"),
            (Some("-1"), "error"),
            (Some(""), "error"),
            (Some("invalid"), "error"),
            (Some("4294967296"), "error"),
        ] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", "service::pool_settings_tests::pool_size_defaults_and_invalid_values_are_not_silently_ignored", "--nocapture"]).env(CHILD, expected);
            if let Some(value) = value {
                child.env("DB_POOL_MAX", value);
            } else {
                child.env_remove("DB_POOL_MAX");
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{value:?}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[cfg(test)]
mod locale_tests {
    use super::*;
    use crate::ent::{TrustedAdminActor, TrustedAuditActor, TrustedAuditRequest};
    use serde_json::json;

    async fn service() -> Service {
        #[cfg(feature = "sqlite")]
        let service = init("sqlite::memory:").await.unwrap();
        #[cfg(feature = "postgres")]
        let service =
            init(&std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL required"))
                .await
                .unwrap();
        service.migrate().await.unwrap();
        service
    }

    fn request() -> TrustedAuditRequest {
        TrustedAuditRequest::from_http(ulid::Ulid::generate().to_string(), None, None, None)
    }

    fn admin() -> TrustedAuditContext {
        TrustedAuditContext::admin_control_plane(
            TrustedAdminActor::admin("01JZ000000000000000000000A"),
            request(),
        )
    }

    fn account(user_id: &str) -> TrustedAuditContext {
        TrustedAuditContext::application(TrustedAuditActor::user(user_id), request())
    }

    async fn user(svc: &Service) -> User {
        let unique = ulid::Ulid::generate().to_string();
        svc.create_user(
            Profile::new(format!("{unique}@example.test"), unique).attrs(
                json!({"locale":"en", "private":"PRIVATE_ATTRIBUTE", "nested":{"keep":true}}),
            ),
            CredentialType::Password,
            "unused-hash",
            None,
            admin(),
        )
        .await
        .unwrap()
    }

    async fn events(svc: &Service, user_id: &str) -> Vec<JsonValue> {
        svc.query_outbox_events(&OutboxEventFilter::default(), 10000, 0)
            .await
            .unwrap()
            .into_iter()
            .map(|row| serde_json::from_str::<JsonValue>(&row.payload).unwrap())
            .filter(|event| event["resource"]["id"] == user_id)
            .collect()
    }

    #[tokio::test]
    #[cfg_attr(feature = "postgres", ignore = "requires PostgreSQL")]
    async fn locale_save_merges_current_attributes_and_appends_one_safe_event() {
        let svc = service().await;
        let original = user(&svc).await;
        // An administrator changes the account after the caller read it.
        let mut current = original.clone();
        current.given_name = Some("New admin name".into());
        current.attrs["nested"]["keep"] = json!("updated by admin");
        current.attrs["new"] = json!({"private":"ADMIN_ATTRIBUTE"});
        let current = svc.update_user(current, admin()).await.unwrap();
        let before_events = events(&svc, &original.id).await;
        let updated = svc
            .update_user_locale(&original.id, "it", account(&original.id))
            .await
            .unwrap();
        let mut expected = serde_json::to_value(&current).unwrap();
        expected["attrs"]["locale"] = json!("it");
        expected["updatedAt"] = serde_json::to_value(updated.updated_at).unwrap();
        assert_eq!(serde_json::to_value(&updated).unwrap(), expected);
        assert_eq!(
            serde_json::to_value(svc.get_user_by_id(&original.id).await.unwrap().unwrap()).unwrap(),
            expected
        );
        let after_events = events(&svc, &original.id).await;
        assert_eq!(after_events.len(), before_events.len() + 1);
        let event = after_events
            .iter()
            .find(|event| event["metadata"]["source"] == "account")
            .unwrap();
        assert_eq!(event["action"], "user.updated");
        assert_eq!(event["actor"]["type"], "user");
        assert_eq!(event["actor"]["id"], original.id);
        assert_eq!(event["scope"]["kind"], "application");
        assert_eq!(event["before"], json!({"locale":"en"}));
        assert_eq!(event["after"], json!({"locale":"it"}));
        assert_eq!(
            event["metadata"],
            json!({"source":"account", "changed_fields":["attrs.locale"]})
        );
        assert!(!event.to_string().contains("PRIVATE_ATTRIBUTE"));
        assert!(!event.to_string().contains("ADMIN_ATTRIBUTE"));
    }

    #[tokio::test]
    #[cfg_attr(feature = "postgres", ignore = "requires PostgreSQL")]
    async fn locale_save_rejects_every_other_actor_or_scope_without_writes() {
        let svc = service().await;
        let user = user(&svc).await;
        let contexts = [
            admin(),
            TrustedAuditContext::application(TrustedAuditActor::admin(&user.id), request()),
            TrustedAuditContext::application(TrustedAuditActor::anonymous(), request()),
            account("01JZ000000000000000000000B"),
            TrustedAuditContext::organization(
                TrustedAuditActor::user(&user.id),
                request(),
                Some("01JZ000000000000000000000C"),
                None,
            )
            .unwrap(),
            TrustedAuditContext::system_control_plane(),
        ];
        let before_events = events(&svc, &user.id).await;
        for context in contexts {
            for locale in ["it", "en"] {
                assert!(
                    svc.update_user_locale(&user.id, locale, context.clone())
                        .await
                        .is_err()
                );
                assert_eq!(
                    serde_json::to_value(svc.get_user_by_id(&user.id).await.unwrap().unwrap())
                        .unwrap(),
                    serde_json::to_value(&user).unwrap()
                );
                assert_eq!(events(&svc, &user.id).await, before_events);
            }
        }
    }

    #[tokio::test]
    #[cfg_attr(feature = "postgres", ignore = "requires PostgreSQL")]
    async fn unchanged_locale_does_not_write_or_append_an_event() {
        let svc = service().await;
        let user = user(&svc).await;
        let before_events = events(&svc, &user.id).await;
        let updated = svc
            .update_user_locale(&user.id, "en", account(&user.id))
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(updated).unwrap(),
            serde_json::to_value(&user).unwrap()
        );
        assert_eq!(events(&svc, &user.id).await, before_events);
    }
}
