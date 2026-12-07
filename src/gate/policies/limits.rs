use crate::err::{ErrorCode, ErrorResponse};
use crate::gate::RuntimeSnapshot;
use crate::gate::policies::org_limits::OrgLimitOverrides;
use crate::gate::usage::StoreUsage;
use crate::{
    gate::limits::{
        LimitPoint, TrafficLimit, attribute_name, check_traffic_limit, configuration_error,
        validate_limit,
    },
    web::limits::{insert_limit_headers, limited_response},
};
use crate::{iam::auth::subject::Subject, obs::telemetry};
use ::http::HeaderMap;
use gate::cfg::{OnMissingOrg, OnStoreError};
use lim::{LimitKind, RateLimitDecision, RateLimitError};

const DEFAULT_RATE_LIMIT: &str = "default";

/// Limit policies selected by a route: at most one rate limit and one quota
/// per scope. Org-scoped checks run against the subject's active org bucket
/// alongside (before) the subject-scoped ones. `quota_cost` comes from the
/// router — one request costs the same no matter whose bucket it charges.
#[derive(Debug)]
pub struct SelectedLimitPolicies {
    pub subject_rate: Option<SelectedLimit>,
    pub subject_quota: Option<SelectedLimit>,
    pub org_rate: Option<OrgScopedLimit>,
    pub org_quota: Option<OrgScopedLimit>,
    pub quota_cost: u64,
}

impl Default for SelectedLimitPolicies {
    fn default() -> Self {
        Self {
            subject_rate: None,
            subject_quota: None,
            org_rate: None,
            org_quota: None,
            quota_cost: 1,
        }
    }
}

#[derive(Debug)]
pub struct SelectedLimit {
    pub name: String,
    pub on_store_error: OnStoreError,
}

#[cfg(test)]
impl From<String> for SelectedLimit {
    fn from(name: String) -> Self {
        Self {
            name,
            on_store_error: OnStoreError::Allow,
        }
    }
}

#[cfg(test)]
impl From<&str> for SelectedLimit {
    fn from(name: &str) -> Self {
        name.to_owned().into()
    }
}

#[derive(Debug)]
pub struct OrgScopedLimit {
    pub limit: String,
    pub on_missing: OnMissingOrg,
    pub on_store_error: OnStoreError,
}

struct SelectedLimits {
    subject_key: String,
    /// Absent for an anonymous request on a route without a `rate_limit`
    /// policy: only ingress bounds its network.
    rate_limit_name: Option<String>,
    quota_name: Option<String>,
}

/// Which bucket an org-scoped check should consume when the subject has —
/// or lacks — an org context.
enum OrgTarget<'a> {
    Org(&'a str),
    Ip,
}

/// `client` is the client network per-address limits count
/// ([`crate::srv::client_ip::ClientNetwork`]).
pub async fn apply_limits(
    runtime: &RuntimeSnapshot,
    subject: Option<&Subject>,
    client: &str,
    headers: &mut HeaderMap,
    policies: SelectedLimitPolicies,
    usage: &mut StoreUsage,
) -> Result<(), ErrorResponse> {
    let org_id = subject.and_then(|subject| subject.org_id.as_deref());

    // One cached lookup per request, only when a route actually carries
    // org-scoped policies and the subject acts in an org.
    let org_overrides = match org_id {
        Some(org_id) if policies.org_rate.is_some() || policies.org_quota.is_some() => {
            crate::gate::policies::org_limits::limit_overrides(org_id).await?
        }
        _ => Default::default(),
    };

    apply_selected_limits(
        runtime,
        subject,
        client,
        headers,
        policies,
        &org_overrides,
        usage,
    )
    .await
}

struct LimitCheck {
    name: String,
    key: String,
    kind: LimitKind,
    scope: &'static str,
    on_store_error: OnStoreError,
    /// Keyed by the client address: an anonymous subject or `ip_fallback`.
    by_address: bool,
}

fn org_check(
    org_id: Option<&str>,
    client: &str,
    policy: Option<&OrgScopedLimit>,
    override_name: Option<&str>,
    kind: LimitKind,
) -> Result<Option<LimitCheck>, ErrorResponse> {
    let Some(policy) = policy else {
        return Ok(None);
    };
    let policy_kind = match kind {
        LimitKind::Rate => "rate_limit",
        LimitKind::Quota => "quota",
    };
    let (name, key, scope, by_address) = match org_target(org_id, policy.on_missing, policy_kind)? {
        Some(OrgTarget::Org(id)) => (
            override_name.unwrap_or(&policy.limit),
            match kind {
                LimitKind::Rate => store::keys::limits::org_rate(id),
                LimitKind::Quota => store::keys::limits::org_quota(id),
            },
            "org",
            false,
        ),
        Some(OrgTarget::Ip) => (
            policy.limit.as_str(),
            match kind {
                LimitKind::Rate => store::keys::limits::org_ip_rate(client),
                LimitKind::Quota => store::keys::limits::org_ip_quota(client),
            },
            "ip",
            true,
        ),
        None => return Ok(None),
    };
    Ok(Some(LimitCheck {
        name: name.into(),
        key,
        kind,
        scope,
        on_store_error: policy.on_store_error,
        by_address,
    }))
}

async fn apply_selected_limits(
    runtime: &RuntimeSnapshot,
    subject: Option<&Subject>,
    client: &str,
    headers: &mut HeaderMap,
    policies: SelectedLimitPolicies,
    overrides: &OrgLimitOverrides,
    usage: &mut StoreUsage,
) -> Result<(), ErrorResponse> {
    let selected = select_limits(
        subject,
        client,
        policies
            .subject_rate
            .as_ref()
            .map(|policy| policy.name.as_str()),
        policies
            .subject_quota
            .as_ref()
            .map(|policy| policy.name.as_str()),
    )?;
    let org_id = subject.and_then(|subject| subject.org_id.as_deref());
    let limiter = &runtime.core.limiter;
    let mut checks = Vec::with_capacity(4);
    if let Some(check) = org_check(
        org_id,
        client,
        policies.org_rate.as_ref(),
        overrides.rate_limit.as_deref(),
        LimitKind::Rate,
    )? {
        checks.push(check);
    }
    if let Some(name) = selected.rate_limit_name {
        checks.push(LimitCheck {
            name,
            key: store::keys::limits::subject_rate(&selected.subject_key),
            kind: LimitKind::Rate,
            scope: "subject",
            on_store_error: policies
                .subject_rate
                .as_ref()
                .map_or(OnStoreError::Allow, |policy| policy.on_store_error),
            by_address: subject.is_none(),
        });
    }
    if let Some(check) = org_check(
        org_id,
        client,
        policies.org_quota.as_ref(),
        overrides.quota.as_deref(),
        LimitKind::Quota,
    )? {
        checks.push(check);
    }
    if let Some(name) = selected.quota_name {
        checks.push(LimitCheck {
            name,
            key: store::keys::limits::subject_quota(&selected.subject_key),
            kind: LimitKind::Quota,
            scope: "subject",
            on_store_error: policies
                .subject_quota
                .as_ref()
                .map_or(OnStoreError::Allow, |policy| policy.on_store_error),
            by_address: subject.is_none(),
        });
    }
    // All selected references must be valid before any consuming check runs.
    // Config/attribute mistakes must not charge unrelated valid buckets.
    for check in &checks {
        validate_limit(limiter, &check.name, check.kind, check.scope)?;
        // A durable balance belongs to a subject or an organization: whatever
        // the configuration, a client address never writes one to SQL.
        if check.by_address && limiter.is_durable(&check.name) {
            return Err(configuration_error(
                &check.name,
                check.kind,
                check.scope,
                &RateLimitError::InvalidConfig("durable quota keyed by a client address".into()),
            ));
        }
    }
    let mut rate_checks = Vec::with_capacity(2);
    let mut quota_checks = Vec::with_capacity(2);
    for check in checks {
        let cost = (check.kind == LimitKind::Quota).then_some(policies.quota_cost);
        let Some(decision) = run_check(runtime, &check, cost, usage).await? else {
            continue;
        };
        match check.kind {
            LimitKind::Rate => push_rate_check(&mut rate_checks, decision, check.scope)?,
            LimitKind::Quota => push_quota_check(&mut quota_checks, decision, check.scope)?,
        }
    }
    if let Some((decision, scope)) = binding_check(&rate_checks) {
        insert_limit_headers(headers, decision, scope, "x-ratelimit");
    }
    if let Some((decision, scope)) = binding_check(&quota_checks) {
        insert_limit_headers(headers, decision, scope, "x-quota");
    }
    Ok(())
}

fn org_target<'a>(
    org_id: Option<&'a str>,
    on_missing: OnMissingOrg,
    policy_kind: &'static str,
) -> Result<Option<OrgTarget<'a>>, ErrorResponse> {
    match org_id {
        Some(org_id) => Ok(Some(OrgTarget::Org(org_id))),
        None => match on_missing {
            OnMissingOrg::Skip => Ok(None),
            OnMissingOrg::IpFallback => Ok(Some(OrgTarget::Ip)),
            OnMissingOrg::Deny => {
                telemetry::record_gateway_policy(policy_kind, "denied");
                Err(ErrorResponse::new(
                    ErrorCode::GatewayOrganizationContextRequired,
                ))
            }
        },
    }
}

async fn run_check(
    runtime: &RuntimeSnapshot,
    check: &LimitCheck,
    cost: Option<u64>,
    usage: &mut StoreUsage,
) -> Result<Option<RateLimitDecision>, ErrorResponse> {
    let point = match check.kind {
        LimitKind::Rate => LimitPoint::RateLimit,
        LimitKind::Quota => LimitPoint::Quota,
    };
    let (decision, commands) = store::observe::count_commands(check_traffic_limit(
        runtime,
        point,
        check.on_store_error,
        TrafficLimit {
            name: &check.name,
            key: &check.key,
            scope: check.scope,
            cost,
        },
    ))
    .await;
    usage.record_limit(check.kind, commands);
    decision
}

fn push_rate_check(
    checks: &mut Vec<(RateLimitDecision, &'static str)>,
    decision: RateLimitDecision,
    scope: &'static str,
) -> Result<(), ErrorResponse> {
    if !decision.is_allowed() {
        telemetry::record_gateway_policy("rate_limit", "denied");
        return Err(limited_response(
            &decision,
            scope,
            ErrorCode::GatewayRateLimitExceeded,
            "x-ratelimit",
        ));
    }
    telemetry::record_gateway_policy("rate_limit", "allowed");
    checks.push((decision, scope));
    Ok(())
}

fn push_quota_check(
    checks: &mut Vec<(RateLimitDecision, &'static str)>,
    decision: RateLimitDecision,
    scope: &'static str,
) -> Result<(), ErrorResponse> {
    if !decision.is_allowed() {
        telemetry::record_gateway_policy("quota", "denied");
        return Err(limited_response(
            &decision,
            scope,
            ErrorCode::GatewayQuotaExceeded,
            "x-quota",
        ));
    }
    telemetry::record_gateway_policy("quota", "allowed");
    checks.push((decision, scope));
    Ok(())
}

/// The check to report in response headers: the one closest to exhaustion.
fn binding_check<'a>(
    checks: &'a [(RateLimitDecision, &'static str)],
) -> Option<(&'a RateLimitDecision, &'static str)> {
    checks
        .iter()
        .min_by_key(|(decision, _)| decision.remaining)
        .map(|(decision, scope)| (decision, *scope))
}

fn select_limits(
    subject: Option<&Subject>,
    client: &str,
    rate_limit_override: Option<&str>,
    quota_override: Option<&str>,
) -> Result<SelectedLimits, ErrorResponse> {
    // A route's rate_limit policy applies to anonymous callers too, keyed by
    // their client network. Without one, an anonymous request charges no
    // resource rate limit at all.
    let mut rate_limit_name = rate_limit_override.map(str::to_string);
    let mut quota_name = quota_override.map(str::to_string);
    let mut subject_key = client.to_string();

    if let Some(subject) = subject {
        if rate_limit_name.is_none() {
            rate_limit_name = Some(DEFAULT_RATE_LIMIT.to_string());
        }
        if rate_limit_name.as_deref() == Some(DEFAULT_RATE_LIMIT)
            && let Some(rate_limit) =
                attribute_name(&subject.attrs, "rate_limit", LimitKind::Rate, "subject")?
        {
            rate_limit_name = Some(rate_limit.to_string());
        }

        if quota_name.is_none()
            && let Some(quota) =
                attribute_name(&subject.attrs, "quota", LimitKind::Quota, "subject")?
        {
            quota_name = Some(quota.to_string());
        }

        subject_key = subject.id.clone();
    }

    Ok(SelectedLimits {
        subject_key,
        rate_limit_name,
        quota_name,
    })
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "memory"))]
mod validation_tests;
