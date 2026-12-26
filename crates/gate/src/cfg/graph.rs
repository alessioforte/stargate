pub use super::network::IpNetwork;
use crate::cfg::{
    CompiledIngress, CompiledRuntimeSettings, Limit, LoadBalancer, MtlsConfig, ResponseMode,
    {AuthStrategy, EnvProfile, LimitScope, OnMissingOrg, UpstreamProtocol},
};
pub use crate::path::PathTemplate;
use indexmap::IndexMap;
use regex::Regex;
use std::error::Error;
use std::fmt::{Display, Formatter};

#[derive(Debug, Clone)]
pub struct CompiledConfig {
    pub schema: String,
    pub ingress: CompiledIngress,
    pub runtime: CompiledRuntimeSettings,
    pub limits: Vec<Limit>,
    pub mtls: Option<MtlsConfig>,
    pub http: HttpGraph,
}

#[derive(Debug, Clone, Default)]
pub struct HttpGraph {
    pub upstreams: IndexMap<String, UpstreamNode>,
    pub services: IndexMap<String, ServiceNode>,
    pub middlewares: IndexMap<String, MiddlewareNode>,
    pub policies: IndexMap<String, PolicyNode>,
    pub routers: Vec<RouterNode>,
}

#[derive(Debug, Clone)]
pub struct UpstreamNode {
    pub name: String,
    pub targets: Vec<UpstreamTargetNode>,
    pub load_balancer: LoadBalancer,
    pub transport: Option<TransportNode>,
    pub internal_context: Option<InternalContextNode>,
    pub forward_credentials: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalContextNode {
    pub audience: String,
}

#[derive(Debug, Clone)]
pub struct UpstreamTargetNode {
    pub url: String,
    pub weight: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct TransportNode {
    pub connect_timeout: Option<String>,
    pub protocols: Vec<UpstreamProtocol>,
}

#[derive(Debug, Clone)]
pub enum ServiceNode {
    LoadBalancer {
        name: String,
        upstream: String,
    },
    Weighted {
        name: String,
        services: Vec<WeightedServiceNode>,
    },
    Mirror {
        name: String,
        service: String,
        mirrors: Vec<MirrorServiceNode>,
    },
    Failover {
        name: String,
        service: String,
        failovers: Vec<String>,
        on_status: Vec<u16>,
    },
    DirectResponse {
        name: String,
        status: u16,
        headers: Vec<HeaderValueNode>,
        body: Option<ResponseBodyNode>,
    },
}

#[derive(Debug, Clone)]
pub struct WeightedServiceNode {
    pub service: String,
    pub weight: u16,
}

#[derive(Debug, Clone)]
pub struct MirrorServiceNode {
    pub service: String,
    pub percent: u8,
}

#[derive(Debug, Clone)]
pub struct HeaderValueNode {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub enum ResponseBodyNode {
    Text(String),
    Json(serde_json::Value),
}

#[derive(Debug, Clone)]
pub enum MiddlewareNode {
    StripPrefix {
        prefixes: Vec<String>,
    },
    AddPrefix {
        prefix: String,
    },
    ReplacePathRegex {
        pattern: Regex,
        replacement: String,
    },
    PreserveHost,
    RequestHeaders {
        add: Vec<HeaderValueNode>,
        set: Vec<HeaderValueNode>,
        remove: Vec<String>,
    },
    ResponseHeaders {
        add: Vec<HeaderValueNode>,
        set: Vec<HeaderValueNode>,
        remove: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub enum PolicyNode {
    Auth {
        strategies: Vec<AuthStrategy>,
        audience: Option<String>,
        allow_query_token: bool,
    },
    AccessControl {
        resource: String,
        env: Option<EnvProfile>,
    },
    RateLimit {
        limit: String,
        scope: LimitScope,
        on_missing: OnMissingOrg,
        on_store_error: crate::cfg::OnStoreError,
    },
    Quota {
        limit: String,
        scope: LimitScope,
        on_missing: OnMissingOrg,
        on_store_error: crate::cfg::OnStoreError,
    },
}

#[derive(Debug, Clone)]
pub struct RouterNode {
    pub allow_encoded_slashes: bool,
    pub response_mode: ResponseMode,
    pub request_timeout: TimeoutOverride,
    pub upload_idle_timeout: TimeoutOverride,
    pub websocket: WebSocketLimits,
    pub name: String,
    pub priority: i32,
    pub order: usize,
    pub matcher: MatchExprNode,
    pub service: String,
    pub middlewares: Vec<String>,
    pub policies: Vec<String>,
    /// Quota units one request on this route consumes, charged to every
    /// quota bucket that applies (policy-selected and subject `attrs.quota`).
    pub quota_cost: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutOverride {
    Inherit,
    Disabled,
    Duration(std::time::Duration),
}

/// Limits applied to both sides of a proxied WebSocket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSocketLimits {
    pub max_message_bytes: usize,
    pub max_frame_bytes: usize,
}

impl Default for WebSocketLimits {
    fn default() -> Self {
        Self {
            max_message_bytes: 8 * 1024 * 1024,
            max_frame_bytes: 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone)]
pub enum MatchExprNode {
    All(Vec<MatchExprNode>),
    Any(Vec<MatchExprNode>),
    Not(Box<MatchExprNode>),
    Host(ValuePredicate),
    Method(Vec<String>),
    Path(PathPredicate),
    Header(NamedValuePredicate),
    Query(NamedValuePredicate),
    Cookie(NamedValuePredicate),
    SourceIp(SourceIpPredicate),
}

#[derive(Debug, Clone)]
pub enum ValuePredicate {
    Eq(String),
    Prefix(String),
    Suffix(String),
    Contains(String),
    Regex(Regex),
    Present(bool),
    OneOf(Vec<String>),
}

#[derive(Debug, Clone)]
pub enum PathPredicate {
    Exact {
        canonical: String,
        comparison: String,
    },
    Prefix(String),
    Template(PathTemplate),
    Regex(Regex),
}

#[derive(Debug, Clone)]
pub struct NamedValuePredicate {
    pub name: String,
    pub predicate: ValuePredicate,
}

#[derive(Debug, Clone)]
pub struct SourceIpPredicate {
    pub networks: Vec<IpNetwork>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub path: String,
    pub message: String,
}

impl CompileError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl Display for CompileError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl Error for CompileError {}
