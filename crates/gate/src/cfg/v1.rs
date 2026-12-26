use super::OnStoreError;
use super::graph::{
    CompileError, CompiledConfig, HeaderValueNode, HttpGraph, InternalContextNode, MatchExprNode,
    MiddlewareNode, MirrorServiceNode, NamedValuePredicate, PathPredicate, PathTemplate,
    PolicyNode, ResponseBodyNode, RouterNode, ServiceNode, SourceIpPredicate, TimeoutOverride,
    TransportNode, UpstreamNode, UpstreamTargetNode, ValuePredicate, WebSocketLimits,
    WeightedServiceNode,
};
use super::limit::{default_on_store_error, is_default_on_store_error};
use super::{
    Ingress, Limit, LimitSpec, LoadBalancer, MtlsConfig, ResponseMode, RuntimeSettings, SCHEMA,
};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const INTERNAL_CONTEXT_HEADER: &str = "stargate-context";
const INTERNAL_CONTEXT_AUDIENCE_MAX_BYTES: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub schema: String,
    pub ingress: Ingress,
    #[serde(default)]
    pub runtime: RuntimeSettings,
    #[serde(default)]
    pub limits: IndexMap<String, LimitSpec>,
    #[serde(default)]
    pub mtls: Option<MtlsConfig>,
    #[serde(default)]
    pub http: HttpConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema: SCHEMA.to_string(),
            runtime: RuntimeSettings::default(),
            ingress: Ingress::default(),
            limits: IndexMap::from([
                ("ingress".into(), LimitSpec::ingress_default()),
                ("default".into(), LimitSpec::resource_default()),
            ]),
            mtls: None,
            http: HttpConfig::default(),
        }
    }
}

impl Config {
    pub fn to_yaml_string(&self) -> Result<String, serde_saphyr::SerializeError> {
        serde_saphyr::to_string(self)
    }

    pub fn compile(&self) -> Result<CompiledConfig, CompileError> {
        if self.schema != SCHEMA {
            return Err(CompileError::new("schema", format!("expected {}", SCHEMA)));
        }

        let runtime = self.runtime.compile()?;
        let limits = compile_limits(&self.limits)?;
        let ingress = self.ingress.compile(&self.limits)?;
        let default = self.limits.get("default").ok_or_else(|| {
            CompileError::new(
                "limits.default",
                "a configured default rate limit is required",
            )
        })?;
        default
            .validate_rate()
            .map_err(|message| CompileError::new("limits.default", message))?;
        let upstreams = compile_upstreams(&self.http.upstreams)?;
        let middlewares = compile_middlewares(&self.http.middlewares, &self.http.routers)?;
        let policies = compile_policies(&self.http.policies, &self.limits)?;

        validate_service_refs(&self.http.services, &upstreams)?;
        let services = compile_services(&self.http.services)?;
        let routers = compile_routers(
            &self.http.routers,
            &self.http.services,
            &self.http.middlewares,
            &self.http.policies,
            &self.limits,
        )?;

        Ok(CompiledConfig {
            schema: self.schema.clone(),
            runtime,
            ingress,
            limits,
            mtls: self.mtls.clone(),
            http: HttpGraph {
                upstreams,
                services,
                middlewares,
                policies,
                routers,
            },
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, utoipa::ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnvProfile {
    None,
    Basic,
    Geo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HttpConfig {
    #[serde(default)]
    pub upstreams: IndexMap<String, Upstream>,
    #[serde(default)]
    pub services: IndexMap<String, Service>,
    #[serde(default)]
    pub middlewares: IndexMap<String, Middleware>,
    #[serde(default)]
    pub policies: IndexMap<String, Policy>,
    #[serde(default)]
    pub routers: IndexMap<String, Router>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Upstream {
    pub targets: Vec<UpstreamTarget>,
    #[serde(default)]
    pub load_balancer: LoadBalancer,
    #[serde(default)]
    pub transport: Option<Transport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_context: Option<InternalContext>,
    #[serde(default)]
    pub forward_credentials: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InternalContext {
    #[serde(default)]
    pub audience: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpstreamTarget {
    pub url: String,
    #[serde(default)]
    pub weight: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transport {
    #[serde(default)]
    pub connect_timeout: Option<String>,
    #[serde(default)]
    pub protocols: Vec<UpstreamProtocol>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamProtocol {
    Http1,
    Http2,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Service {
    LoadBalancer {
        upstream: String,
    },
    Weighted {
        services: Vec<WeightedService>,
    },
    Mirror {
        service: String,
        mirrors: Vec<MirrorService>,
    },
    Failover {
        service: String,
        failovers: Vec<String>,
        #[serde(default)]
        on_status: Vec<u16>,
    },
    DirectResponse {
        status: u16,
        #[serde(default)]
        headers: Vec<HeaderValue>,
        #[serde(default)]
        body: Option<ResponseBody>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeightedService {
    pub name: String,
    pub weight: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirrorService {
    pub service: String,
    pub percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeaderValue {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ResponseBody {
    Text { text: String },
    Json { json: serde_json::Value },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Middleware {
    StripPrefix {
        prefixes: Vec<String>,
    },
    AddPrefix {
        prefix: String,
    },
    ReplacePathRegex {
        pattern: String,
        replacement: String,
    },
    PreserveHost,
    RequestHeaders {
        #[serde(default)]
        add: Vec<HeaderValue>,
        #[serde(default)]
        set: Vec<HeaderValue>,
        #[serde(default)]
        remove: Vec<String>,
    },
    ResponseHeaders {
        #[serde(default)]
        add: Vec<HeaderValue>,
        #[serde(default)]
        set: Vec<HeaderValue>,
        #[serde(default)]
        remove: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Policy {
    Auth {
        strategies: Vec<AuthStrategy>,
        #[serde(default)]
        audience: Option<String>,
        /// Read the gateway token from `token`, `access_token`, or `jwt` query
        /// parameters. Off by default: query tokens leak into logs, referrers,
        /// and caches, so a route must opt in.
        #[serde(default)]
        allow_query_token: bool,
    },
    AccessControl {
        resource: String,
        #[serde(default)]
        env: Option<EnvProfile>,
    },
    RateLimit {
        limit: String,
        #[serde(default)]
        scope: LimitScope,
        #[serde(default)]
        on_missing: Option<OnMissingOrg>,
        #[serde(
            default = "default_on_store_error",
            skip_serializing_if = "is_default_on_store_error"
        )]
        on_store_error: String,
    },
    Quota {
        limit: String,
        #[serde(default)]
        scope: LimitScope,
        #[serde(default)]
        on_missing: Option<OnMissingOrg>,
        #[serde(
            default = "default_on_store_error",
            skip_serializing_if = "is_default_on_store_error"
        )]
        on_store_error: String,
    },
}

/// Whose bucket a rate limit / quota check consumes: the authenticated
/// subject's (or client IP for anonymous traffic), or the subject's active
/// organization's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitScope {
    #[default]
    Subject,
    Org,
}

/// What an org-scoped check does when the subject has no organization.
/// Only valid together with `scope: org`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnMissingOrg {
    /// Let the request through this check (default).
    #[default]
    Skip,
    /// Apply the limit keyed by client IP instead.
    IpFallback,
    /// Reject the request: the route requires an org context.
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthStrategy {
    Jwt,
    #[serde(rename = "oauth")]
    OAuth,
    ApiKey,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Router {
    /// Preserve %2F inside path segments on this router.
    #[serde(default)]
    pub allow_encoded_slashes: bool,
    #[serde(default)]
    pub response_mode: ResponseMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeouts: Option<RouterTimeouts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websocket: Option<RouterWebSocket>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(rename = "match")]
    pub matcher: MatchExpr,
    pub service: String,
    #[serde(default)]
    pub middlewares: Vec<String>,
    #[serde(default)]
    pub policies: Vec<String>,
    /// Quota units one request on this route consumes (default 1). Charged
    /// to every quota bucket that applies: attached `quota` policies of any
    /// scope and the subject's `attrs.quota`.
    #[serde(default)]
    pub quota_cost: Option<u64>,
}

/// Per-router WebSocket frame limits. Both sides of a proxied WebSocket use
/// them: the client connection and the upstream one.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouterWebSocket {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_message_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_frame_bytes: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouterTimeouts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_idle: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchExpr {
    All(Vec<MatchExpr>),
    Any(Vec<MatchExpr>),
    Not(Box<MatchExpr>),
    Host(ValueMatch),
    Method(Vec<String>),
    Path(PathMatch),
    Header(NamedValueMatch),
    Query(NamedValueMatch),
    Cookie(NamedValueMatch),
    SourceIp(SourceIpMatch),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ValueMatch {
    #[serde(default)]
    pub eq: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub suffix: Option<String>,
    #[serde(default)]
    pub contains: Option<String>,
    #[serde(default)]
    pub regex: Option<String>,
    #[serde(default)]
    pub present: Option<bool>,
    #[serde(default)]
    pub one_of: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PathMatch {
    #[serde(default)]
    pub exact: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub regex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamedValueMatch {
    pub name: String,
    #[serde(flatten)]
    pub value: ValueMatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceIpMatch {
    pub cidrs: Vec<String>,
}

fn compile_limits(limits: &IndexMap<String, LimitSpec>) -> Result<Vec<Limit>, CompileError> {
    let mut out = Vec::with_capacity(limits.len());
    for (name, spec) in limits {
        if name.trim().is_empty() {
            return Err(CompileError::new("limits", "limit name cannot be empty"));
        }
        spec.validate()
            .map_err(|message| CompileError::new(format!("limits.{name}"), message))?;
        out.push(Limit::new(name.clone(), spec.clone()));
    }
    Ok(out)
}

fn compile_upstreams(
    upstreams: &IndexMap<String, Upstream>,
) -> Result<IndexMap<String, UpstreamNode>, CompileError> {
    let mut out = IndexMap::new();

    for (name, upstream) in upstreams {
        upstream.load_balancer.probe_interval().map_err(|message| {
            CompileError::new(
                format!("http.upstreams.{name}.load_balancer.liveness_probe.interval"),
                message,
            )
        })?;
        if let Some(probe) = &upstream.load_balancer.liveness_probe {
            probe.timeout().map_err(|message| {
                CompileError::new(
                    format!("http.upstreams.{name}.load_balancer.liveness_probe.timeout"),
                    message,
                )
            })?;
            match probe.protocol {
                super::load_balancer::ProbeProtocol::Http if probe.service.is_some() => {
                    return Err(CompileError::new(
                        format!("http.upstreams.{name}.load_balancer.liveness_probe.service"),
                        "service is only allowed for gRPC probes",
                    ));
                }
                super::load_balancer::ProbeProtocol::Http if probe.path.is_none() => {
                    return Err(CompileError::new(
                        format!("http.upstreams.{name}.load_balancer.liveness_probe.path"),
                        "HTTP probes require a path",
                    ));
                }
                super::load_balancer::ProbeProtocol::Grpc => {
                    if probe.path.is_some() {
                        return Err(CompileError::new(
                            format!("http.upstreams.{name}.load_balancer.liveness_probe.path"),
                            "path is only allowed for HTTP probes",
                        ));
                    }
                    let protocols = upstream
                        .transport
                        .as_ref()
                        .map(|transport| transport.protocols.as_slice())
                        .unwrap_or_default();
                    if !protocols.is_empty() && !protocols.contains(&UpstreamProtocol::Http2) {
                        return Err(CompileError::new(
                            format!("http.upstreams.{name}.load_balancer.liveness_probe.protocol"),
                            "gRPC probes require HTTP/2 to be enabled",
                        ));
                    }
                }
                _ => {}
            }
        }
        if upstream.targets.is_empty() {
            return Err(CompileError::new(
                format!("http.upstreams.{}.targets", name),
                "at least one target is required",
            ));
        }

        let mut targets = Vec::with_capacity(upstream.targets.len());
        for (idx, target) in upstream.targets.iter().enumerate() {
            let path = format!("http.upstreams.{}.targets[{}]", name, idx);
            if target.url.trim().is_empty() || !target.url.contains("://") {
                return Err(CompileError::new(
                    format!("{}.url", path),
                    "target url must include a scheme",
                ));
            }
            if target.weight == Some(0) {
                return Err(CompileError::new(
                    format!("{}.weight", path),
                    "target weight must be greater than zero",
                ));
            }
            targets.push(UpstreamTargetNode {
                url: target.url.clone(),
                weight: target.weight,
            });
        }

        if let Some(transport) = &upstream.transport {
            let mut seen = HashSet::new();
            for (idx, protocol) in transport.protocols.iter().enumerate() {
                if !seen.insert(*protocol as u8) {
                    return Err(CompileError::new(
                        format!("http.upstreams.{}.transport.protocols[{}]", name, idx),
                        "duplicate protocol",
                    ));
                }
            }
        }

        if upstream.forward_credentials && upstream.internal_context.is_some() {
            return Err(CompileError::new(
                format!("http.upstreams.{}.forward_credentials", name),
                "cannot forward credentials with internal context",
            ));
        }

        out.insert(
            name.clone(),
            UpstreamNode {
                name: name.clone(),
                targets,
                load_balancer: upstream.load_balancer.clone(),
                transport: upstream.transport.as_ref().map(|transport| TransportNode {
                    connect_timeout: transport.connect_timeout.clone(),
                    protocols: transport.protocols.clone(),
                }),
                internal_context: compile_internal_context(
                    name,
                    upstream.internal_context.as_ref(),
                )?,
                forward_credentials: upstream.forward_credentials,
            },
        );
    }

    Ok(out)
}

fn compile_internal_context(
    upstream_name: &str,
    context: Option<&InternalContext>,
) -> Result<Option<InternalContextNode>, CompileError> {
    let Some(context) = context else {
        return Ok(None);
    };
    let path = format!("http.upstreams.{}.internal_context.audience", upstream_name);
    let audience = context
        .audience
        .as_deref()
        .ok_or_else(|| CompileError::new(&path, "audience is required"))?;
    if audience.trim().is_empty() {
        return Err(CompileError::new(&path, "audience cannot be blank"));
    }
    if audience.len() > INTERNAL_CONTEXT_AUDIENCE_MAX_BYTES {
        return Err(CompileError::new(
            path,
            format!(
                "audience cannot exceed {} UTF-8 bytes",
                INTERNAL_CONTEXT_AUDIENCE_MAX_BYTES
            ),
        ));
    }
    Ok(Some(InternalContextNode {
        audience: audience.to_owned(),
    }))
}

fn compile_path(
    value: &str,
    field: String,
    allow_encoded_slashes: bool,
) -> Result<String, CompileError> {
    crate::canonical_path(value, allow_encoded_slashes)
        .map(|path| path.into_owned())
        .map_err(|message| CompileError::new(field, message))
}

fn compile_prefix(
    value: &str,
    field: String,
    allow_encoded_slashes: bool,
) -> Result<String, CompileError> {
    let mut prefix = compile_path(value, field, allow_encoded_slashes)?;
    if prefix.len() > 1 && prefix.ends_with('/') {
        prefix.pop();
    }
    Ok(prefix)
}

fn compile_match_prefix(
    value: &str,
    field: String,
    allow_encoded_slashes: bool,
) -> Result<String, CompileError> {
    let prefix = compile_prefix(value, field, allow_encoded_slashes)?;
    Ok(crate::comparison_path(&prefix).into_owned())
}

fn compile_middlewares(
    middlewares: &IndexMap<String, Middleware>,
    routers: &IndexMap<String, Router>,
) -> Result<IndexMap<String, MiddlewareNode>, CompileError> {
    let mut out = IndexMap::new();
    // A shared prefix must be valid on every router that uses it.
    let restricted: HashSet<_> = routers
        .values()
        .filter(|router| !router.allow_encoded_slashes)
        .flat_map(|router| &router.middlewares)
        .collect();
    for (name, middleware) in middlewares {
        let allow_encoded_slashes = !restricted.contains(name);
        let node = match middleware {
            Middleware::StripPrefix { prefixes } => {
                if prefixes.is_empty() {
                    return Err(CompileError::new(
                        format!("http.middlewares.{}.prefixes", name),
                        "at least one prefix is required",
                    ));
                }
                MiddlewareNode::StripPrefix {
                    prefixes: prefixes
                        .iter()
                        .enumerate()
                        .map(|(index, prefix)| {
                            compile_match_prefix(
                                prefix,
                                format!("http.middlewares.{name}.prefixes[{index}]"),
                                allow_encoded_slashes,
                            )
                        })
                        .collect::<Result<_, _>>()?,
                }
            }
            Middleware::AddPrefix { prefix } => MiddlewareNode::AddPrefix {
                prefix: compile_prefix(
                    prefix,
                    format!("http.middlewares.{name}.prefix"),
                    allow_encoded_slashes,
                )?,
            },
            Middleware::ReplacePathRegex {
                pattern,
                replacement,
            } => {
                if replacement.contains(['?', '#']) {
                    return Err(CompileError::new(
                        format!("http.middlewares.{name}.replacement"),
                        "path replacement cannot contain a query or fragment",
                    ));
                }
                MiddlewareNode::ReplacePathRegex {
                    pattern: compile_regex(format!("http.middlewares.{name}.pattern"), pattern)?,
                    replacement: replacement.clone(),
                }
            }
            Middleware::PreserveHost => MiddlewareNode::PreserveHost,
            Middleware::RequestHeaders { add, set, remove } => MiddlewareNode::RequestHeaders {
                add: compile_headers(format!("http.middlewares.{}.add", name), add)?,
                set: compile_headers(format!("http.middlewares.{}.set", name), set)?,
                remove: compile_header_removals(
                    format!("http.middlewares.{}.remove", name),
                    remove,
                )?,
            },
            Middleware::ResponseHeaders { add, set, remove } => MiddlewareNode::ResponseHeaders {
                add: compile_headers(format!("http.middlewares.{}.add", name), add)?,
                set: compile_headers(format!("http.middlewares.{}.set", name), set)?,
                remove: compile_header_removals(
                    format!("http.middlewares.{}.remove", name),
                    remove,
                )?,
            },
        };

        out.insert(name.clone(), node);
    }

    Ok(out)
}

fn compile_policies(
    policies: &IndexMap<String, Policy>,
    limits: &IndexMap<String, LimitSpec>,
) -> Result<IndexMap<String, PolicyNode>, CompileError> {
    let mut out = IndexMap::new();

    for (name, policy) in policies {
        let node = match policy {
            Policy::Auth {
                strategies,
                audience,
                allow_query_token,
            } => {
                if strategies.is_empty() {
                    return Err(CompileError::new(
                        format!("http.policies.{}.strategies", name),
                        "at least one auth strategy is required",
                    ));
                }

                let audience_path = format!("http.policies.{}.audience", name);
                let audience = match (strategies.contains(&AuthStrategy::OAuth), audience) {
                    (true, Some(audience))
                        if audience.trim() == audience
                            && audience.split_whitespace().count() == 1
                            && audience.len() <= INTERNAL_CONTEXT_AUDIENCE_MAX_BYTES =>
                    {
                        Some(audience.clone())
                    }
                    (true, Some(_)) => {
                        return Err(CompileError::new(
                            audience_path,
                            "OAuth audience must be one nonblank value of at most 256 UTF-8 bytes",
                        ));
                    }
                    (true, None) => {
                        return Err(CompileError::new(
                            audience_path,
                            "audience is required for the oauth auth strategy",
                        ));
                    }
                    (false, Some(_)) => {
                        return Err(CompileError::new(
                            audience_path,
                            "audience is only valid with the oauth auth strategy",
                        ));
                    }
                    (false, None) => None,
                };
                PolicyNode::Auth {
                    strategies: strategies.clone(),
                    audience,
                    allow_query_token: *allow_query_token,
                }
            }
            Policy::AccessControl { resource, env } => {
                if resource.trim().is_empty() {
                    return Err(CompileError::new(
                        format!("http.policies.{}.resource", name),
                        "resource cannot be empty",
                    ));
                }
                PolicyNode::AccessControl {
                    resource: resource.clone(),
                    env: *env,
                }
            }
            Policy::RateLimit {
                limit,
                scope,
                on_missing,
                on_store_error,
            } => {
                validate_policy_limit(name, limit, limits, lim::LimitKind::Rate)?;
                let on_missing = resolve_on_missing(name, *scope, *on_missing)?;
                PolicyNode::RateLimit {
                    limit: limit.clone(),
                    scope: *scope,
                    on_missing,
                    on_store_error: OnStoreError::compile(
                        on_store_error,
                        format!("http.policies.{name}.on_store_error"),
                    )?,
                }
            }
            Policy::Quota {
                limit,
                scope,
                on_missing,
                on_store_error,
            } => {
                validate_policy_limit(name, limit, limits, lim::LimitKind::Quota)?;
                let on_missing = resolve_on_missing(name, *scope, *on_missing)?;
                // A durable balance belongs to an organization or subject, never to
                // a client address that anyone can rotate.
                if on_missing == OnMissingOrg::IpFallback && limits[limit].is_durable() {
                    return Err(CompileError::new(
                        format!("http.policies.{name}.on_missing"),
                        format!(
                            "quota policy '{name}' uses calendar limit '{limit}', which cannot \
                             fall back to the client address"
                        ),
                    ));
                }
                PolicyNode::Quota {
                    limit: limit.clone(),
                    scope: *scope,
                    on_missing,
                    on_store_error: OnStoreError::compile(
                        on_store_error,
                        format!("http.policies.{name}.on_store_error"),
                    )?,
                }
            }
        };

        out.insert(name.clone(), node);
    }

    Ok(out)
}

/// A subject-scoped durable quota charges the authenticated subject; without
/// an auth policy an anonymous request would be keyed by its client address.
fn validate_durable_quota_subjects(
    router_name: &str,
    router: &Router,
    policies: &IndexMap<String, Policy>,
    limits: &IndexMap<String, LimitSpec>,
) -> Result<(), CompileError> {
    let authenticated = router
        .policies
        .iter()
        .any(|policy| matches!(policies[policy], Policy::Auth { .. }));
    if authenticated {
        return Ok(());
    }
    for (idx, policy) in router.policies.iter().enumerate() {
        if let Policy::Quota {
            limit,
            scope: LimitScope::Subject,
            ..
        } = &policies[policy]
            && limits[limit].is_durable()
        {
            return Err(CompileError::new(
                format!("http.routers.{router_name}.policies[{idx}]"),
                format!(
                    "quota policy '{policy}' uses calendar limit '{limit}', which needs an \
                     authenticated subject: add an auth policy to the router"
                ),
            ));
        }
    }
    Ok(())
}

fn resolve_on_missing(
    policy_name: &str,
    scope: LimitScope,
    on_missing: Option<OnMissingOrg>,
) -> Result<OnMissingOrg, CompileError> {
    match (scope, on_missing) {
        (LimitScope::Subject, Some(_)) => Err(CompileError::new(
            format!("http.policies.{}.on_missing", policy_name),
            "`on_missing` is only valid with `scope: org`",
        )),
        (_, on_missing) => Ok(on_missing.unwrap_or_default()),
    }
}

fn validate_policy_limit(
    policy_name: &str,
    limit: &str,
    limits: &IndexMap<String, LimitSpec>,
    expected: lim::LimitKind,
) -> Result<(), CompileError> {
    let path = format!("http.policies.{policy_name}.limit");
    let spec = limits
        .get(limit)
        .ok_or_else(|| CompileError::new(&path, format!("unknown {expected} '{limit}'")))?;
    if spec.kind() != expected {
        return Err(CompileError::new(
            path,
            format!("must reference a {expected} limit"),
        ));
    }
    if expected == lim::LimitKind::Rate {
        spec.validate_rate()
            .map_err(|message| CompileError::new(path, message))?;
    }
    Ok(())
}

fn validate_service_refs(
    services: &IndexMap<String, Service>,
    upstreams: &IndexMap<String, UpstreamNode>,
) -> Result<(), CompileError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum VisitState {
        Visiting,
        Visited,
    }

    fn visit(
        name: &str,
        services: &IndexMap<String, Service>,
        upstreams: &IndexMap<String, UpstreamNode>,
        states: &mut HashMap<String, VisitState>,
        stack: &mut Vec<String>,
    ) -> Result<(), CompileError> {
        match states.get(name).copied() {
            Some(VisitState::Visited) => return Ok(()),
            Some(VisitState::Visiting) => {
                stack.push(name.to_string());
                return Err(CompileError::new(
                    format!("http.services.{}", name),
                    format!("service cycle detected: {}", stack.join(" -> ")),
                ));
            }
            None => {}
        }

        let service = services.get(name).ok_or_else(|| {
            CompileError::new(
                format!("http.services.{}", name),
                "referenced service does not exist",
            )
        })?;

        states.insert(name.to_string(), VisitState::Visiting);
        stack.push(name.to_string());

        match service {
            Service::LoadBalancer { upstream } => {
                if !upstreams.contains_key(upstream) {
                    return Err(CompileError::new(
                        format!("http.services.{}.upstream", name),
                        format!("unknown upstream '{}'", upstream),
                    ));
                }
            }
            Service::Weighted { services: refs } => {
                if refs.is_empty() {
                    return Err(CompileError::new(
                        format!("http.services.{}.services", name),
                        "weighted service requires at least one child service",
                    ));
                }
                for (idx, child) in refs.iter().enumerate() {
                    if child.weight == 0 {
                        return Err(CompileError::new(
                            format!("http.services.{}.services[{}].weight", name, idx),
                            "weight must be greater than zero",
                        ));
                    }
                    visit(&child.name, services, upstreams, states, stack)?;
                }
            }
            Service::Mirror {
                service: primary,
                mirrors,
            } => {
                if mirrors.is_empty() {
                    return Err(CompileError::new(
                        format!("http.services.{}.mirrors", name),
                        "mirror service requires at least one mirror",
                    ));
                }
                visit(primary, services, upstreams, states, stack)?;
                for (idx, mirror) in mirrors.iter().enumerate() {
                    if mirror.percent == 0 || mirror.percent > 100 {
                        return Err(CompileError::new(
                            format!("http.services.{}.mirrors[{}].percent", name, idx),
                            "mirror percent must be between 1 and 100",
                        ));
                    }
                    visit(&mirror.service, services, upstreams, states, stack)?;
                }
            }
            Service::Failover {
                service: primary,
                failovers,
                on_status,
            } => {
                if failovers.is_empty() {
                    return Err(CompileError::new(
                        format!("http.services.{}.failovers", name),
                        "failover service requires at least one fallback",
                    ));
                }
                if on_status
                    .iter()
                    .any(|status| *status < 100 || *status > 599)
                {
                    return Err(CompileError::new(
                        format!("http.services.{}.on_status", name),
                        "statuses must be valid HTTP status codes",
                    ));
                }
                visit(primary, services, upstreams, states, stack)?;
                for child in failovers {
                    visit(child, services, upstreams, states, stack)?;
                }
            }
            Service::DirectResponse { status, .. } => {
                if *status < 100 || *status > 599 {
                    return Err(CompileError::new(
                        format!("http.services.{}.status", name),
                        "status must be a valid HTTP status code",
                    ));
                }
            }
        }

        stack.pop();
        states.insert(name.to_string(), VisitState::Visited);
        Ok(())
    }

    let mut states = HashMap::new();
    let mut stack = Vec::new();

    for name in services.keys() {
        visit(name, services, upstreams, &mut states, &mut stack)?;
    }

    Ok(())
}

fn compile_services(
    services: &IndexMap<String, Service>,
) -> Result<IndexMap<String, ServiceNode>, CompileError> {
    let mut out = IndexMap::new();

    for (name, service) in services {
        let node = match service {
            Service::LoadBalancer { upstream } => ServiceNode::LoadBalancer {
                name: name.clone(),
                upstream: upstream.clone(),
            },
            Service::Weighted { services } => ServiceNode::Weighted {
                name: name.clone(),
                services: services
                    .iter()
                    .map(|service| WeightedServiceNode {
                        service: service.name.clone(),
                        weight: service.weight,
                    })
                    .collect(),
            },
            Service::Mirror { service, mirrors } => ServiceNode::Mirror {
                name: name.clone(),
                service: service.clone(),
                mirrors: mirrors
                    .iter()
                    .map(|mirror| MirrorServiceNode {
                        service: mirror.service.clone(),
                        percent: mirror.percent,
                    })
                    .collect(),
            },
            Service::Failover {
                service,
                failovers,
                on_status,
            } => ServiceNode::Failover {
                name: name.clone(),
                service: service.clone(),
                failovers: failovers.clone(),
                on_status: on_status.clone(),
            },
            Service::DirectResponse {
                status,
                headers,
                body,
            } => ServiceNode::DirectResponse {
                name: name.clone(),
                status: *status,
                headers: compile_headers(format!("http.services.{}.headers", name), headers)?,
                body: body.as_ref().map(compile_response_body),
            },
        };

        out.insert(name.clone(), node);
    }

    Ok(out)
}

fn compile_routers(
    routers: &IndexMap<String, Router>,
    services: &IndexMap<String, Service>,
    middlewares: &IndexMap<String, Middleware>,
    policies: &IndexMap<String, Policy>,
    limits: &IndexMap<String, LimitSpec>,
) -> Result<Vec<RouterNode>, CompileError> {
    let mut out = Vec::with_capacity(routers.len());

    for (order, (name, router)) in routers.iter().enumerate() {
        if !services.contains_key(&router.service) {
            return Err(CompileError::new(
                format!("http.routers.{}.service", name),
                format!("unknown service '{}'", router.service),
            ));
        }

        for (idx, middleware) in router.middlewares.iter().enumerate() {
            if !middlewares.contains_key(middleware) {
                return Err(CompileError::new(
                    format!("http.routers.{}.middlewares[{}]", name, idx),
                    format!("unknown middleware '{}'", middleware),
                ));
            }
        }

        for (idx, policy) in router.policies.iter().enumerate() {
            if !policies.contains_key(policy) {
                return Err(CompileError::new(
                    format!("http.routers.{}.policies[{}]", name, idx),
                    format!("unknown policy '{}'", policy),
                ));
            }
        }
        validate_durable_quota_subjects(name, router, policies, limits)?;

        if router.quota_cost == Some(0) {
            return Err(CompileError::new(
                format!("http.routers.{}.quota_cost", name),
                "quota_cost must be greater than zero",
            ));
        }

        let compile_timeout = |field: &str,
                               value: Option<&str>|
         -> Result<TimeoutOverride, CompileError> {
            let Some(value) = value else {
                return Ok(TimeoutOverride::Inherit);
            };
            let path = format!("http.routers.{name}.timeouts.{field}");
            if value == "none" {
                if router.response_mode != ResponseMode::Stream {
                    return Err(CompileError::new(
                        path,
                        "none requires response_mode: stream",
                    ));
                }
                return Ok(TimeoutOverride::Disabled);
            }
            let duration = tools::parse_duration(value)
                .ok()
                .filter(|value| {
                    !value.is_zero() && std::time::Instant::now().checked_add(*value).is_some()
                })
                .ok_or_else(|| {
                    CompileError::new(path, "must be a positive, representable duration or none")
                })?;
            Ok(TimeoutOverride::Duration(duration))
        };
        let request_timeout = compile_timeout(
            "request",
            router
                .timeouts
                .as_ref()
                .and_then(|timeouts| timeouts.request.as_deref()),
        )?;
        let upload_idle_timeout = compile_timeout(
            "upload_idle",
            router
                .timeouts
                .as_ref()
                .and_then(|timeouts| timeouts.upload_idle.as_deref()),
        )?;
        let websocket = compile_websocket(&router.websocket, name)?;

        out.push(RouterNode {
            allow_encoded_slashes: router.allow_encoded_slashes,
            name: name.clone(),
            response_mode: router.response_mode,
            request_timeout,
            upload_idle_timeout,
            websocket,
            priority: router.priority.unwrap_or(0),
            order,
            matcher: compile_match_expr(
                &router.matcher,
                format!("http.routers.{}.match", name),
                router.allow_encoded_slashes,
            )?,
            service: router.service.clone(),
            middlewares: router.middlewares.clone(),
            policies: router.policies.clone(),
            quota_cost: router.quota_cost.unwrap_or(1),
        });
    }

    out.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.order.cmp(&b.order))
    });

    Ok(out)
}

fn compile_websocket(
    websocket: &Option<RouterWebSocket>,
    router: &str,
) -> Result<WebSocketLimits, CompileError> {
    let mut limits = WebSocketLimits::default();
    let Some(websocket) = websocket else {
        return Ok(limits);
    };
    if let Some(value) = websocket.max_message_bytes {
        if value == 0 {
            return Err(CompileError::new(
                format!("http.routers.{router}.websocket.max_message_bytes"),
                "must be greater than zero",
            ));
        }
        limits.max_message_bytes = value;
    }
    if let Some(value) = websocket.max_frame_bytes {
        if value == 0 {
            return Err(CompileError::new(
                format!("http.routers.{router}.websocket.max_frame_bytes"),
                "must be greater than zero",
            ));
        }
        limits.max_frame_bytes = value;
    }
    Ok(limits)
}

fn compile_match_expr(
    expr: &MatchExpr,
    path: String,
    allow_encoded_slashes: bool,
) -> Result<MatchExprNode, CompileError> {
    match expr {
        MatchExpr::All(values) => {
            if values.is_empty() {
                return Err(CompileError::new(
                    path,
                    "all requires at least one child matcher",
                ));
            }
            Ok(MatchExprNode::All(
                values
                    .iter()
                    .enumerate()
                    .map(|(idx, value)| {
                        compile_match_expr(
                            value,
                            format!("{}.all[{}]", path, idx),
                            allow_encoded_slashes,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ))
        }
        MatchExpr::Any(values) => {
            if values.is_empty() {
                return Err(CompileError::new(
                    path,
                    "any requires at least one child matcher",
                ));
            }
            Ok(MatchExprNode::Any(
                values
                    .iter()
                    .enumerate()
                    .map(|(idx, value)| {
                        compile_match_expr(
                            value,
                            format!("{}.any[{}]", path, idx),
                            allow_encoded_slashes,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ))
        }
        MatchExpr::Not(value) => Ok(MatchExprNode::Not(Box::new(compile_match_expr(
            value,
            format!("{}.not", path),
            allow_encoded_slashes,
        )?))),
        MatchExpr::Host(value) => Ok(MatchExprNode::Host(compile_value_match(
            value,
            format!("{}.host", path),
        )?)),
        MatchExpr::Method(methods) => {
            if methods.is_empty() {
                return Err(CompileError::new(
                    path,
                    "method requires at least one value",
                ));
            }
            Ok(MatchExprNode::Method(
                methods
                    .iter()
                    .map(|value| value.to_ascii_uppercase())
                    .collect(),
            ))
        }
        MatchExpr::Path(value) => Ok(MatchExprNode::Path(compile_path_match(
            value,
            format!("{}.path", path),
            allow_encoded_slashes,
        )?)),
        MatchExpr::Header(value) => Ok(MatchExprNode::Header(compile_named_value_match(
            value,
            format!("{}.header", path),
        )?)),
        MatchExpr::Query(value) => Ok(MatchExprNode::Query(compile_named_value_match(
            value,
            format!("{}.query", path),
        )?)),
        MatchExpr::Cookie(value) => Ok(MatchExprNode::Cookie(compile_named_value_match(
            value,
            format!("{}.cookie", path),
        )?)),
        MatchExpr::SourceIp(value) => {
            if value.cidrs.is_empty() {
                return Err(CompileError::new(
                    path,
                    "source_ip requires at least one cidr",
                ));
            }
            Ok(MatchExprNode::SourceIp(SourceIpPredicate {
                networks: value
                    .cidrs
                    .iter()
                    .filter_map(|raw| crate::graph::IpNetwork::parse(raw))
                    .collect(),
            }))
        }
    }
}

fn compile_named_value_match(
    value: &NamedValueMatch,
    path: String,
) -> Result<NamedValuePredicate, CompileError> {
    if value.name.trim().is_empty() {
        return Err(CompileError::new(
            format!("{}.name", path),
            "name cannot be empty",
        ));
    }

    Ok(NamedValuePredicate {
        name: value.name.to_ascii_lowercase(),
        predicate: compile_value_match(&value.value, path)?,
    })
}

fn compile_value_match(value: &ValueMatch, path: String) -> Result<ValuePredicate, CompileError> {
    let mut matches = Vec::new();

    if let Some(v) = &value.eq {
        matches.push(("eq", ValuePredicate::Eq(v.clone())));
    }
    if let Some(v) = &value.prefix {
        matches.push(("prefix", ValuePredicate::Prefix(v.clone())));
    }
    if let Some(v) = &value.suffix {
        matches.push(("suffix", ValuePredicate::Suffix(v.clone())));
    }
    if let Some(v) = &value.contains {
        matches.push(("contains", ValuePredicate::Contains(v.clone())));
    }
    if let Some(v) = &value.regex {
        matches.push((
            "regex",
            ValuePredicate::Regex(compile_regex(format!("{}.regex", path), v)?),
        ));
    }
    if let Some(v) = value.present {
        matches.push(("present", ValuePredicate::Present(v)));
    }
    if let Some(v) = &value.one_of {
        if v.is_empty() {
            return Err(CompileError::new(
                format!("{}.one_of", path),
                "one_of requires at least one value",
            ));
        }
        matches.push(("one_of", ValuePredicate::OneOf(v.clone())));
    }

    if matches.len() != 1 {
        return Err(CompileError::new(
            path,
            "exactly one matcher operator must be set",
        ));
    }

    Ok(matches.pop().unwrap().1)
}

fn compile_path_match(
    value: &PathMatch,
    path: String,
    allow_encoded_slashes: bool,
) -> Result<PathPredicate, CompileError> {
    let mut matches = Vec::new();

    if let Some(v) = &value.exact {
        let canonical = compile_path(v, format!("{path}.exact"), allow_encoded_slashes)?;
        matches.push(PathPredicate::Exact {
            comparison: crate::comparison_path(&canonical).into_owned(),
            canonical,
        });
    }
    if let Some(v) = &value.prefix {
        matches.push(PathPredicate::Prefix(compile_match_prefix(
            v,
            format!("{path}.prefix"),
            allow_encoded_slashes,
        )?));
    }
    if let Some(v) = &value.template {
        let canonical = compile_path(v, format!("{path}.template"), allow_encoded_slashes)?;
        matches.push(PathPredicate::Template(PathTemplate::new(canonical)));
    }
    if let Some(v) = &value.regex {
        matches.push(PathPredicate::Regex(compile_regex(
            format!("{}.regex", path),
            v,
        )?));
    }

    if matches.len() != 1 {
        return Err(CompileError::new(
            path,
            "exactly one path matcher must be set",
        ));
    }

    Ok(matches.pop().unwrap())
}

fn compile_headers(
    path: String,
    headers: &[HeaderValue],
) -> Result<Vec<HeaderValueNode>, CompileError> {
    headers
        .iter()
        .enumerate()
        .map(|(idx, header)| {
            let name_path = format!("{}[{}].name", path, idx);
            if header.name.trim().is_empty() {
                return Err(CompileError::new(name_path, "header name cannot be empty"));
            }
            ensure_not_reserved_header(&name_path, &header.name)?;
            Ok(HeaderValueNode {
                name: header.name.to_ascii_lowercase(),
                value: header.value.clone(),
            })
        })
        .collect()
}

fn compile_header_removals(path: String, headers: &[String]) -> Result<Vec<String>, CompileError> {
    headers
        .iter()
        .enumerate()
        .map(|(idx, header)| {
            let header_path = format!("{}[{}]", path, idx);
            if header.trim().is_empty() {
                return Err(CompileError::new(
                    &header_path,
                    "header name cannot be empty",
                ));
            }
            ensure_not_reserved_header(&header_path, header)?;
            Ok(header.to_ascii_lowercase())
        })
        .collect()
}

fn ensure_not_reserved_header(path: &str, name: &str) -> Result<(), CompileError> {
    if name.eq_ignore_ascii_case(INTERNAL_CONTEXT_HEADER) {
        return Err(CompileError::new(
            path,
            format!("'{}' is reserved by Stargate", INTERNAL_CONTEXT_HEADER),
        ));
    }
    Ok(())
}

fn compile_response_body(body: &ResponseBody) -> ResponseBodyNode {
    match body {
        ResponseBody::Text { text } => ResponseBodyNode::Text(text.clone()),
        ResponseBody::Json { json } => ResponseBodyNode::Json(json.clone()),
    }
}

fn compile_regex(path: String, pattern: &str) -> Result<Regex, CompileError> {
    Regex::new(pattern)
        .map_err(|error| CompileError::new(path, format!("invalid regex: {}", error)))
}

#[cfg(test)]
mod tests {
    use super::{Config, TimeoutOverride};
    use crate::{
        cfg::AuthStrategy,
        graph::{
            MatchExprNode, MiddlewareNode, PathPredicate, PolicyNode, ServiceNode, ValuePredicate,
            WebSocketLimits,
        },
    };

    fn parse_config(yaml: &str) -> Config {
        serde_saphyr::from_str(yaml).expect("config should parse")
    }

    #[test]
    fn path_matchers_and_middleware_prefixes_are_canonical() {
        let mut raw = serde_json::to_value(Config::default()).unwrap();
        raw["http"] = serde_json::json!({
            "services": {"local": {"kind": "direct_response", "status": 200}},
            "middlewares": {
                "strip": {"kind": "strip_prefix", "prefixes": ["/%61pi/%40scope/"]},
                "add": {"kind": "add_prefix", "prefix": "/v%32/%40scope"}
            },
            "routers": {"api": {
                "match": {"any": [
                    {"path": {"exact": "/%61pi/a%3ab/"}},
                    {"path": {"prefix": "/%61pi/%40scope/"}},
                    {"path": {"template": "/%61pi/{id}"}}
                ]},
                "middlewares": ["strip", "add"], "service": "local"
            }}
        });
        let compile = |raw| {
            serde_json::from_value::<Config>(raw)
                .unwrap()
                .compile()
                .map(|cfg| cfg.http)
        };
        let graph = compile(raw.clone()).unwrap();
        let router = &graph.routers[0];
        assert!(!router.allow_encoded_slashes);
        let MatchExprNode::Any(paths) = &router.matcher else {
            panic!()
        };
        assert!(
            matches!(&paths[0], MatchExprNode::Path(PathPredicate::Exact { canonical, comparison }) if canonical == "/api/a%3Ab/" && comparison == "/api/a:b/")
        );
        assert!(
            matches!(&paths[1], MatchExprNode::Path(PathPredicate::Prefix(s)) if s == "/api/@scope")
        );
        assert!(
            matches!(&paths[2], MatchExprNode::Path(PathPredicate::Template(s)) if s.canonical == "/api/{id}")
        );
        assert!(
            matches!(&graph.middlewares["strip"], MiddlewareNode::StripPrefix { prefixes } if prefixes == &["/api/@scope"])
        );
        assert!(
            matches!(&graph.middlewares["add"], MiddlewareNode::AddPrefix { prefix } if prefix == "/v2/%40scope")
        );

        for (op, value) in [
            ("exact", "/a%2fb"),
            ("prefix", "/a//"),
            ("template", "/%2e/{id}"),
        ] {
            let mut bad = raw.clone();
            bad["http"]["routers"]["api"]["match"]["any"][1]["path"] =
                serde_json::json!({(op):value});
            assert_eq!(
                compile(bad).unwrap_err().path,
                format!("http.routers.api.match.any[1].path.{op}")
            );
        }
        let mut bad = raw.clone();
        bad["http"]["middlewares"]["strip"]["prefixes"][0] = "/%".into();
        assert_eq!(
            compile(bad).unwrap_err().path,
            "http.middlewares.strip.prefixes[0]"
        );
        for replacement in ["/items?q=$1", "/items#$1"] {
            let mut bad = raw.clone();
            bad["http"]["middlewares"]["rewrite"] = serde_json::json!({
                "kind":"replace_path_regex", "pattern":"^/api/(.*)$", "replacement":replacement
            });
            assert_eq!(
                compile(bad).unwrap_err().path,
                "http.middlewares.rewrite.replacement"
            );
        }
        raw["http"]["middlewares"]["add"]["prefix"] = "/a%2fb".into();
        assert_eq!(
            compile(raw.clone()).unwrap_err().path,
            "http.middlewares.add.prefix"
        );
        raw["http"]["routers"]["api"]["allow_encoded_slashes"] = true.into();
        assert!(compile(raw).unwrap().routers[0].allow_encoded_slashes);
    }

    #[test]
    fn validates_router_timeout_overrides() {
        let mut raw = serde_json::to_value(Config::default()).unwrap();
        raw["http"] = serde_json::json!({
            "services": {"local": {"kind": "direct_response", "status": 200}},
            "routers": {"api": {"match": {"path": {"prefix": "/"}}, "service": "local"}}
        });
        for field in ["request", "upload_idle"] {
            for invalid in ["bad", "0s", "-1s", "none"] {
                let mut value = raw.clone();
                value["http"]["routers"]["api"]["timeouts"][field] = invalid.into();
                let error = serde_json::from_value::<Config>(value)
                    .unwrap()
                    .compile()
                    .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("http.routers.api.timeouts.{field}"))
                );
            }
        }
        raw["http"]["routers"]["api"]["response_mode"] = "stream".into();
        raw["http"]["routers"]["api"]["timeouts"] =
            serde_json::json!({"request":"2m", "upload_idle":"none"});
        let compiled = serde_json::from_value::<Config>(raw)
            .unwrap()
            .compile()
            .unwrap();
        assert_eq!(
            compiled.http.routers[0].request_timeout,
            TimeoutOverride::Duration(std::time::Duration::from_secs(120))
        );
        assert_eq!(
            compiled.http.routers[0].upload_idle_timeout,
            TimeoutOverride::Disabled
        );
    }

    #[test]
    fn grpc_probes_require_http2_and_http_probes_require_a_path() {
        let mut raw = serde_json::to_value(Config::default()).unwrap();
        raw["http"] = serde_json::json!({
            "upstreams": {"api": {"targets": [{"url": "http://localhost:50051"}],
                "transport": {"protocols": ["http1"]},
                "load_balancer": {"strategy": "round_robin", "liveness_probe": {"protocol": "grpc", "service": "example.Service"}}}},
            "services": {"api": {"kind": "load_balancer", "upstream": "api"}},
            "routers": {"api": {"match": {"path": {"prefix": "/"}}, "service": "api"}}
        });
        let error = serde_json::from_value::<Config>(raw.clone())
            .unwrap()
            .compile()
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("http.upstreams.api.load_balancer.liveness_probe.protocol")
        );
        raw["http"]["upstreams"]["api"]["transport"]["protocols"] = serde_json::json!(["http2"]);
        serde_json::from_value::<Config>(raw.clone())
            .unwrap()
            .compile()
            .unwrap();
        let mut bad = raw.clone();
        bad["http"]["upstreams"]["api"]["load_balancer"]["liveness_probe"]["path"] =
            "/health".into();
        let error = serde_json::from_value::<Config>(bad)
            .unwrap()
            .compile()
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("http.upstreams.api.load_balancer.liveness_probe.path")
        );
        raw["http"]["upstreams"]["api"]["load_balancer"]["liveness_probe"]["protocol"] =
            "http".into();
        let error = serde_json::from_value::<Config>(raw.clone())
            .unwrap()
            .compile()
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("http.upstreams.api.load_balancer.liveness_probe.service")
        );
        raw["http"]["upstreams"]["api"]["load_balancer"]["liveness_probe"]
            .as_object_mut()
            .unwrap()
            .remove("service");
        let error = serde_json::from_value::<Config>(raw)
            .unwrap()
            .compile()
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("http.upstreams.api.load_balancer.liveness_probe.path")
        );
    }

    #[test]
    fn invalid_probe_timeouts_report_the_field_path_even_on_unused_upstreams() {
        for protocol in ["http", "grpc"] {
            for timeout in [
                "",
                "invalid",
                "-1s",
                "0s",
                "0ms",
                "9223372036854775807s",
                "99999999999999999999999d",
            ] {
                let mut probe = serde_json::json!({"protocol":protocol, "timeout":timeout});
                if protocol == "http" {
                    probe["path"] = "/health".into();
                }
                let mut config = serde_json::to_value(Config::default()).unwrap();
                config["http"] = serde_json::json!({"upstreams":{"api":{
                    "targets":[{"url":"http://localhost:50051"}],
                    "load_balancer":{"strategy":"round_robin", "liveness_probe":probe}
                }}});
                let error = serde_json::from_value::<Config>(config)
                    .unwrap()
                    .compile()
                    .unwrap_err();
                assert_eq!(
                    error.path, "http.upstreams.api.load_balancer.liveness_probe.timeout",
                    "{protocol}: {timeout}"
                );
            }
        }
    }

    #[test]
    fn upstream_credential_forwarding_defaults_off_and_rejects_internal_context() {
        let mut value = serde_json::to_value(Config::default()).unwrap();
        value["http"] = serde_json::json!({
            "upstreams": {"orders": {"targets": [{"url": "http://orders.test"}]}}
        });
        let config: Config = serde_json::from_value(value.clone()).unwrap();
        assert!(!config.http.upstreams["orders"].forward_credentials);
        assert!(!config.compile().unwrap().http.upstreams["orders"].forward_credentials);

        value["http"]["upstreams"]["orders"]["forward_credentials"] = true.into();
        let config: Config = serde_json::from_value(value.clone()).unwrap();
        assert!(config.compile().unwrap().http.upstreams["orders"].forward_credentials);
        value["http"]["upstreams"]["orders"]["internal_context"] =
            serde_json::json!({"audience": "urn:orders"});
        let config: Config = serde_json::from_value(value).unwrap();
        let error = config.compile().unwrap_err();
        assert_eq!(error.path, "http.upstreams.orders.forward_credentials");
    }

    #[test]
    fn validates_router_websocket_limits() {
        let mut raw = serde_json::to_value(Config::default()).unwrap();
        raw["http"] = serde_json::json!({
            "services": {"local": {"kind": "direct_response", "status": 200}},
            "routers": {"api": {"match": {"path": {"prefix": "/"}}, "service": "local"}}
        });
        let mut configured = raw.clone();
        configured["http"]["routers"]["api"]["websocket"] =
            serde_json::json!({"max_message_bytes": 4096, "max_frame_bytes": 1024});
        let compiled = serde_json::from_value::<Config>(configured)
            .unwrap()
            .compile()
            .unwrap();
        assert_eq!(
            compiled.http.routers[0].websocket,
            WebSocketLimits {
                max_message_bytes: 4096,
                max_frame_bytes: 1024,
            }
        );

        let compiled = serde_json::from_value::<Config>(raw.clone())
            .unwrap()
            .compile()
            .unwrap();
        assert_eq!(
            compiled.http.routers[0].websocket,
            WebSocketLimits::default()
        );

        for field in ["max_message_bytes", "max_frame_bytes"] {
            let mut invalid = raw.clone();
            invalid["http"]["routers"]["api"]["websocket"] = serde_json::json!({ field: 0 });
            let error = serde_json::from_value::<Config>(invalid)
                .unwrap()
                .compile()
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("http.routers.api.websocket.{field}"))
            );
        }
    }

    #[test]
    fn auth_policy_opts_into_query_tokens() {
        let compiled = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  policies:
    bearer:
      kind: auth
      strategies: [jwt]
    query:
      kind: auth
      strategies: [jwt]
      allow_query_token: true
"#,
        )
        .compile()
        .expect("auth policies should compile");

        assert!(matches!(
            &compiled.http.policies["bearer"],
            PolicyNode::Auth {
                allow_query_token: false,
                ..
            }
        ));
        assert!(matches!(
            &compiled.http.policies["query"],
            PolicyNode::Auth {
                allow_query_token: true,
                ..
            }
        ));
    }

    #[test]
    fn compiles_oauth_auth_policy_with_exact_audience() {
        let compiled = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  policies:
    app-user:
      kind: auth
      strategies: [oauth]
      audience: gateway
"#,
        )
        .compile()
        .expect("OAuth auth policy should compile");

        match &compiled.http.policies["app-user"] {
            PolicyNode::Auth {
                strategies,
                audience,
                allow_query_token,
            } => {
                assert_eq!(strategies, &[AuthStrategy::OAuth]);
                assert_eq!(audience.as_deref(), Some("gateway"));
                assert!(!allow_query_token);
            }
            other => panic!("unexpected policy node: {other:?}"),
        }
    }

    #[test]
    fn oauth_auth_policy_requires_valid_audience() {
        for (strategies, audience, expected) in [
            ("[oauth]", "", "audience is required"),
            ("[oauth]", "      audience: '   '\n", "OAuth audience"),
            (
                "[jwt]",
                "      audience: gateway\n",
                "only valid with the oauth",
            ),
        ] {
            let yaml = format!(
                "schema: stargate/v1\ningress:\n  limit: ingress\n  timeout: 250ms\nlimits:\n  default:\n    strategy: gcra\n    params:\n      max_burst: 100\n      replenish_1_per: 1s\n  ingress:\n    strategy: gcra\n    params:\n      max_burst: 100\n      replenish_1_per: 100ms\nhttp:\n  policies:\n    auth:\n      kind: auth\n      strategies: {strategies}\n{audience}"
            );
            let error = parse_config(&yaml)
                .compile()
                .expect_err("invalid OAuth audience should fail");
            assert_eq!(error.path, "http.policies.auth.audience");
            assert!(error.to_string().contains(expected));
        }
    }

    #[test]
    fn compiles_named_entities_and_sorts_routers() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
  default:
    strategy: gcra
    params:
      max_burst: 3
      replenish_1_per: 500ms
  daily:
    strategy: quota_tracker
    params:
      limit: 1000
      period: day
      timezone: UTC
http:
  upstreams:
    reports-v1:
      targets:
        - url: http://localhost:4042
      load_balancer:
        strategy: round_robin
    reports-v2:
      targets:
        - url: http://localhost:4043
  services:
    reports-v1:
      kind: load_balancer
      upstream: reports-v1
    reports-v2:
      kind: load_balancer
      upstream: reports-v2
    reports-canary:
      kind: weighted
      services:
        - name: reports-v1
          weight: 95
        - name: reports-v2
          weight: 5
    not-found:
      kind: direct_response
      status: 404
      body:
        json:
          code: ROUTE_NOT_FOUND
  middlewares:
    strip-api:
      kind: strip_prefix
      prefixes: [/api]
    legacy-rewrite:
      kind: replace_path_regex
      pattern: ^/api/legacy/(.*)$
      replacement: /v2/$1
  policies:
    auth-default:
      kind: auth
      strategies: [jwt, api_key]
    reports-read:
      kind: access_control
      resource: financial_reports:read
    rl-default:
      kind: rate_limit
      limit: default
    quota-default:
      kind: quota
      limit: daily
  routers:
    fallback:
      priority: -1000
      match:
        path:
          prefix: /
      service: not-found
    reports-v2-by-header:
      priority: 1000
      match:
        all:
          - host:
              eq: api.example.com
          - path:
              prefix: /api/v1/reports
          - header:
              name: x-version
              eq: v2
      service: reports-v2
      middlewares: [strip-api]
      policies: [auth-default, reports-read, rl-default, quota-default]
      quota_cost: 10
"#,
        );

        let compiled = config.compile().expect("config should compile");
        assert_eq!(compiled.http.routers.len(), 2);
        assert_eq!(compiled.http.routers[0].name, "reports-v2-by-header");
        assert_eq!(compiled.http.routers[0].quota_cost, 10);
        assert_eq!(compiled.http.routers[1].name, "fallback");
        assert_eq!(compiled.http.routers[1].quota_cost, 1);
        assert!(matches!(
            compiled.http.services["reports-canary"],
            ServiceNode::Weighted { .. }
        ));
        assert!(matches!(
            compiled.http.middlewares["legacy-rewrite"],
            MiddlewareNode::ReplacePathRegex { .. }
        ));
        match &compiled.http.routers[0].matcher {
            MatchExprNode::All(conditions) => {
                assert_eq!(conditions.len(), 3);
                assert!(matches!(
                    conditions[1],
                    MatchExprNode::Path(PathPredicate::Prefix(_))
                ));
                assert!(matches!(conditions[2], MatchExprNode::Header(_)));
            }
            other => panic!("unexpected matcher: {other:?}"),
        }
    }

    #[test]
    fn compiles_org_scoped_limit_policies_with_defaults() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
  default:
    strategy: gcra
    params:
      max_burst: 3
      replenish_1_per: 500ms
  org-default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  org-monthly:
    strategy: quota_tracker
    params:
      limit: 1000
      period: day
      timezone: UTC
http:
  services:
    ok:
      kind: direct_response
      status: 200
  policies:
    subject-rate:
      kind: rate_limit
      limit: default
    org-rate:
      kind: rate_limit
      limit: org-default
      scope: org
      on_missing: ip_fallback
    org-quota:
      kind: quota
      limit: org-monthly
      scope: org
  routers:
    api:
      match:
        path:
          prefix: /
      service: ok
      policies: [subject-rate, org-rate, org-quota]
"#,
        );

        let compiled = config.compile().expect("config should compile");

        match &compiled.http.policies["subject-rate"] {
            crate::graph::PolicyNode::RateLimit {
                scope, on_missing, ..
            } => {
                assert_eq!(*scope, super::LimitScope::Subject);
                assert_eq!(*on_missing, super::OnMissingOrg::Skip);
            }
            other => panic!("unexpected policy node: {other:?}"),
        }
        match &compiled.http.policies["org-rate"] {
            crate::graph::PolicyNode::RateLimit {
                scope, on_missing, ..
            } => {
                assert_eq!(*scope, super::LimitScope::Org);
                assert_eq!(*on_missing, super::OnMissingOrg::IpFallback);
            }
            other => panic!("unexpected policy node: {other:?}"),
        }
        match &compiled.http.policies["org-quota"] {
            crate::graph::PolicyNode::Quota {
                scope, on_missing, ..
            } => {
                assert_eq!(*scope, super::LimitScope::Org);
                assert_eq!(*on_missing, super::OnMissingOrg::Skip);
            }
            other => panic!("unexpected policy node: {other:?}"),
        }
    }

    #[test]
    fn rejects_on_missing_with_subject_scope() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
  default:
    strategy: gcra
    params:
      max_burst: 3
      replenish_1_per: 500ms
http:
  services:
    ok:
      kind: direct_response
      status: 200
  policies:
    bad:
      kind: rate_limit
      limit: default
      on_missing: deny
  routers:
    api:
      match:
        path:
          prefix: /
      service: ok
      policies: [bad]
"#,
        );

        let error = config.compile().expect_err("compile should fail");
        assert_eq!(error.path, "http.policies.bad.on_missing");
    }

    /// A calendar quota with the given policies and router policy list.
    fn calendar_quota_config(policies: &str, router_policies: &str) -> Config {
        parse_config(&format!(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
  default:
    strategy: gcra
    params:
      max_burst: 3
      replenish_1_per: 500ms
  monthly:
    strategy: quota_tracker
    params:
      limit: 1000
      period: month
      timezone: UTC
  hourly:
    strategy: quota_tracker
    params:
      limit: 1000
      period: hour
http:
  services:
    ok:
      kind: direct_response
      status: 200
  policies:
    keys:
      kind: auth
      strategies: [api_key]
{policies}
  routers:
    api:
      match:
        path:
          prefix: /
      service: ok
      policies: {router_policies}
"#
        ))
    }

    #[test]
    fn rejects_a_calendar_quota_that_falls_back_to_the_client_address() {
        let config = calendar_quota_config(
            "    billing:\n      kind: quota\n      limit: monthly\n      scope: org\n      on_missing: ip_fallback",
            "[keys, billing]",
        );
        let error = config.compile().expect_err("compile should fail");
        assert_eq!(error.path, "http.policies.billing.on_missing");
        assert!(error.message.contains("'billing'"), "{}", error.message);
    }

    #[test]
    fn rejects_a_subject_calendar_quota_on_a_router_without_auth() {
        let config = calendar_quota_config(
            "    billing:\n      kind: quota\n      limit: monthly",
            "[billing]",
        );
        let error = config.compile().expect_err("compile should fail");
        assert_eq!(error.path, "http.routers.api.policies[0]");
        assert!(error.message.contains("'billing'"), "{}", error.message);
    }

    #[test]
    fn calendar_quotas_compile_for_authenticated_subjects_and_organizations() {
        for (policy, router_policies) in [
            (
                "    billing:\n      kind: quota\n      limit: monthly",
                "[keys, billing]",
            ),
            (
                "    billing:\n      kind: quota\n      limit: monthly\n      scope: org\n      on_missing: skip",
                "[billing]",
            ),
            (
                "    billing:\n      kind: quota\n      limit: hourly\n      scope: org\n      on_missing: ip_fallback",
                "[billing]",
            ),
            (
                "    billing:\n      kind: quota\n      limit: hourly",
                "[billing]",
            ),
        ] {
            calendar_quota_config(policy, router_policies)
                .compile()
                .unwrap_or_else(|error| panic!("{router_policies}: {error:?}"));
        }
    }

    /// `quota_cost` of zero is a compile error.
    #[test]
    fn rejects_zero_router_quota_cost() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  services:
    ok:
      kind: direct_response
      status: 200
  routers:
    api:
      match:
        path:
          prefix: /
      service: ok
      quota_cost: 0
"#,
        );

        let error = config.compile().expect_err("compile should fail");
        assert_eq!(error.path, "http.routers.api.quota_cost");
    }

    #[test]
    fn rejects_unknown_refs() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
  default:
    strategy: gcra
    params:
      max_burst: 3
      replenish_1_per: 500ms
http:
  upstreams:
    reports:
      targets:
        - url: http://localhost:4042
  services:
    reports:
      kind: load_balancer
      upstream: reports
  routers:
    bad:
      match:
        path:
          prefix: /
      service: missing
"#,
        );

        let error = config.compile().expect_err("compile should fail");
        assert_eq!(error.path, "http.routers.bad.service");
    }

    #[test]
    fn rejects_service_cycles() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  services:
    a:
      kind: weighted
      services:
        - name: b
          weight: 1
    b:
      kind: mirror
      service: a
      mirrors:
        - service: a
          percent: 10
"#,
        );

        let error = config.compile().expect_err("compile should fail");
        assert!(error.message.contains("service cycle detected"));
    }

    #[test]
    fn rejects_ambiguous_match_operator() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  upstreams:
    reports:
      targets:
        - url: http://localhost:4042
  services:
    reports:
      kind: load_balancer
      upstream: reports
  routers:
    bad:
      match:
        host:
          eq: api.example.com
          prefix: api.
      service: reports
"#,
        );

        let error = config.compile().expect_err("compile should fail");
        assert_eq!(error.path, "http.routers.bad.match.host");
    }

    #[test]
    fn compiles_regex_matchers() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  upstreams:
    reports:
      targets:
        - url: http://localhost:4042
  services:
    reports:
      kind: load_balancer
      upstream: reports
  routers:
    regex:
      match:
        path:
          regex: ^/api/reports/[0-9]+$
      service: reports
"#,
        );

        let compiled = config.compile().expect("config should compile");
        match &compiled.http.routers[0].matcher {
            MatchExprNode::Path(PathPredicate::Regex(regex)) => {
                assert!(regex.is_match("/api/reports/42"));
            }
            other => panic!("unexpected matcher: {other:?}"),
        }
    }

    #[test]
    fn compiles_value_predicates() {
        let config = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  upstreams:
    reports:
      targets:
        - url: http://localhost:4042
  services:
    reports:
      kind: load_balancer
      upstream: reports
  routers:
    header:
      match:
        header:
          name: x-version
          one_of: [v1, v2]
      service: reports
"#,
        );

        let compiled = config.compile().expect("config should compile");
        match &compiled.http.routers[0].matcher {
            MatchExprNode::Header(value) => {
                assert_eq!(value.name, "x-version");
                assert!(matches!(value.predicate, ValuePredicate::OneOf(_)));
            }
            other => panic!("unexpected matcher: {other:?}"),
        }
    }

    #[test]
    fn internal_context_is_optional_and_compiles_when_present() {
        let absent = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  upstreams:
    orders:
      targets:
        - url: http://orders:8080
"#,
        )
        .compile()
        .expect("config should compile");
        assert!(absent.http.upstreams["orders"].internal_context.is_none());

        let present = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  upstreams:
    orders:
      targets:
        - url: http://orders:8080
      internal_context:
        audience: urn:stargate:service:orders
"#,
        )
        .compile()
        .expect("config should compile");
        assert_eq!(
            present.http.upstreams["orders"]
                .internal_context
                .as_ref()
                .unwrap()
                .audience,
            "urn:stargate:service:orders"
        );
    }

    #[test]
    fn rejects_missing_blank_and_oversized_internal_context_audience() {
        for (audience, message) in [
            (None, "audience is required"),
            (Some("   ".to_owned()), "audience cannot be blank"),
            (
                Some("a".repeat(super::INTERNAL_CONTEXT_AUDIENCE_MAX_BYTES + 1)),
                "audience cannot exceed 256 UTF-8 bytes",
            ),
        ] {
            let audience = audience
                .map(|value| format!("        audience: '{value}'\n"))
                .unwrap_or_else(|| "        {}\n".to_owned());
            let yaml = format!(
                "schema: stargate/v1\ningress:\n  limit: ingress\n  timeout: 250ms\nlimits:\n  default:\n    strategy: gcra\n    params:\n      max_burst: 100\n      replenish_1_per: 1s\n  ingress:\n    strategy: gcra\n    params:\n      max_burst: 100\n      replenish_1_per: 100ms\nhttp:\n  upstreams:\n    orders:\n      targets:\n        - url: http://orders:8080\n      internal_context:\n{audience}"
            );
            let error = parse_config(&yaml)
                .compile()
                .expect_err("compile should fail");
            assert_eq!(
                error.path,
                "http.upstreams.orders.internal_context.audience"
            );
            assert_eq!(error.message, message);
        }
    }

    #[test]
    fn rejects_unknown_internal_context_fields() {
        let error = serde_saphyr::from_str::<Config>(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  upstreams:
    orders:
      targets:
        - url: http://orders:8080
      internal_context:
        audience: urn:stargate:service:orders
        mode: dual
"#,
        )
        .expect_err("unknown block fields must fail parsing");
        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn reserves_internal_context_header_in_all_header_middlewares() {
        for (kind, operation, value, expected_suffix) in [
            (
                "request_headers",
                "add",
                "        - name: Stargate-Context\n          value: spoof",
                "add[0].name",
            ),
            (
                "request_headers",
                "set",
                "        - name: STARGATE-CONTEXT\n          value: spoof",
                "set[0].name",
            ),
            (
                "request_headers",
                "remove",
                "        - stargate-context",
                "remove[0]",
            ),
            (
                "response_headers",
                "add",
                "        - name: Stargate-Context\n          value: spoof",
                "add[0].name",
            ),
            (
                "response_headers",
                "set",
                "        - name: STARGATE-CONTEXT\n          value: spoof",
                "set[0].name",
            ),
            (
                "response_headers",
                "remove",
                "        - stargate-context",
                "remove[0]",
            ),
        ] {
            let yaml = format!(
                "schema: stargate/v1\ningress:\n  limit: ingress\n  timeout: 250ms\nlimits:\n  default:\n    strategy: gcra\n    params:\n      max_burst: 100\n      replenish_1_per: 1s\n  ingress:\n    strategy: gcra\n    params:\n      max_burst: 100\n      replenish_1_per: 100ms\nhttp:\n  middlewares:\n    headers:\n      kind: {kind}\n      {operation}:\n{value}\n"
            );
            let error = parse_config(&yaml)
                .compile()
                .expect_err("compile should fail");
            assert_eq!(
                error.path,
                format!("http.middlewares.headers.{expected_suffix}")
            );
        }
    }

    #[test]
    fn reserves_internal_context_header_in_direct_responses() {
        let error = parse_config(
            r#"
schema: stargate/v1
ingress:
  limit: ingress
  timeout: 250ms
limits:
  default:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 1s
  ingress:
    strategy: gcra
    params:
      max_burst: 100
      replenish_1_per: 100ms
http:
  services:
    response:
      kind: direct_response
      status: 200
      headers:
        - name: Stargate-Context
          value: spoof
"#,
        )
        .compile()
        .expect_err("compile should fail");
        assert_eq!(error.path, "http.services.response.headers[0].name");
    }
}

#[cfg(test)]
mod limit_validation_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_is_a_required_rate_reference_and_never_an_implicit_disable() {
        let valid = serde_json::to_value(Config::default()).unwrap();
        for spec in [
            None,
            Some(
                json!({"strategy":"quota_tracker","params":{"limit":10,"period":"day","timezone":"UTC"}}),
            ),
            Some(json!({"strategy":"token_bucket","params":{"capacity":0,"refill_rate":1}})),
        ] {
            let mut value = valid.clone();
            match spec {
                None => {
                    value["limits"].as_object_mut().unwrap().remove("default");
                }
                Some(spec) => value["limits"]["default"] = spec,
            }
            let config: Config = serde_json::from_value(value).unwrap();
            assert_eq!(config.compile().unwrap_err().path, "limits.default");
        }
    }

    #[test]
    fn policies_require_existing_limits_of_the_right_strategy_kind() {
        for (kind, name) in [
            ("rate_limit", "missing"),
            ("quota", "missing"),
            ("rate_limit", "daily"),
            ("quota", "default"),
        ] {
            let mut value = serde_json::to_value(Config::default()).unwrap();
            value["limits"]["daily"] = json!({"strategy":"quota_tracker","params":{"limit":10,"period":"day","timezone":"UTC"}});
            value["http"]["policies"] = json!({"selected":{"kind":kind,"limit":name}});
            let config: Config = serde_json::from_value(value).unwrap();
            assert_eq!(
                config.compile().unwrap_err().path,
                "http.policies.selected.limit"
            );
        }
        let mut value = serde_json::to_value(Config::default()).unwrap();
        value["limits"]["daily"] = json!({"strategy":"quota_tracker","params":{"limit":10,"period":"day","timezone":"UTC"}});
        value["http"]["policies"] = json!({
            "rate":{"kind":"rate_limit","limit":"default"},
            "quota":{"kind":"quota","limit":"daily"},
            "skipped-org":{"kind":"quota","limit":"daily","scope":"org","on_missing":"skip"}
        });
        assert!(
            serde_json::from_value::<Config>(value)
                .unwrap()
                .compile()
                .is_ok()
        );
    }

    #[test]
    fn calendar_quota_windows_require_a_timezone_and_a_valid_anchor() {
        for (spec, message) in [
            (
                json!({"strategy":"quota_tracker","params":{"limit":10,"period":"month"}}),
                "timezone",
            ),
            (
                json!({"strategy":"quota_tracker","params":{"limit":10,"period":"month","timezone":"Mars/Olympus"}}),
                "timezone",
            ),
            (
                json!({"strategy":"quota_tracker","params":{"limit":10,"period":"day","timezone":"UTC","anchor_day":5}}),
                "anchor_day",
            ),
            (
                json!({"strategy":"quota_tracker","params":{"limit":10,"period":"month","timezone":"UTC","anchor_day":29}}),
                "anchor_day",
            ),
            (
                json!({"strategy":"quota_tracker","params":{"limit":0,"period":"hour"}}),
                "greater than zero",
            ),
        ] {
            let mut value = serde_json::to_value(Config::default()).unwrap();
            value["limits"]["daily"] = spec;
            let config: Config = serde_json::from_value(value).unwrap();
            let error = config.compile().unwrap_err();
            assert_eq!(error.path, "limits.daily");
            assert!(
                error.to_string().contains(message),
                "unexpected error: {error}"
            );
        }

        for spec in [
            json!({"strategy":"quota_tracker","params":{"limit":10,"period":"day","timezone":"UTC"}}),
            json!({"strategy":"quota_tracker","params":{"limit":10,"period":"month","timezone":"Europe/Rome","anchor_day":15}}),
            json!({"strategy":"quota_tracker","params":{"limit":10,"period":"hour"}}),
        ] {
            let mut value = serde_json::to_value(Config::default()).unwrap();
            value["limits"]["daily"] = spec;
            let config: Config = serde_json::from_value(value).unwrap();
            config.compile().unwrap();
        }
    }

    #[test]
    fn short_quota_windows_reject_calendar_settings() {
        for spec in [
            json!({"strategy":"quota_tracker","params":{"limit":10,"period":"hour","timezone":"UTC"}}),
            json!({"strategy":"quota_tracker","params":{"limit":10,"period":"minute","anchor_day":1}}),
        ] {
            let mut value = serde_json::to_value(Config::default()).unwrap();
            value["limits"]["daily"] = spec;
            let config: Config = serde_json::from_value(value).unwrap();
            let error = config.compile().unwrap_err();
            assert_eq!(error.path, "limits.daily");
        }
    }
}
