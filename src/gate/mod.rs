mod authentication;
mod execution;
mod grpc;
mod lifecycle;
pub mod limits;
mod metrics;
mod middlewares;
#[cfg(all(test, feature = "memory"))]
mod performance;
mod policies;
mod request;
pub mod resources;
mod response;
mod routing;
mod snap;
#[cfg(test)]
pub(crate) mod test_support;
mod transport;
mod upstream;
mod usage;

pub(crate) use policies::org_limits::invalidate as invalidate_org_limits;
#[cfg(all(test, feature = "memory"))]
pub(crate) use request::IngressPause;
#[cfg(all(test, feature = "memory"))]
pub(crate) use snap::apply_gateway_config;
pub(crate) use snap::apply_policy_document;
#[cfg(test)]
pub(crate) use snap::prepare_config;
pub(crate) use snap::{
    ConfigActivation, DurableQuotaRestartWarning, save_gateway_config, validate_gateway_document,
};
pub use snap::{Gate, RuntimeSnapshot, retain_runtime};
pub(crate) use snap::{shutdown_config_sync, spawn_config_sync};
#[cfg(test)]
pub(crate) use transport::DeadlineConnector;
pub use transport::{HyperClient, PreparedTransport, connection_timed_out};

use crate::data::store::use_store;
use ::http::Request;
use axum::{
    body::Body,
    response::{IntoResponse, Response},
};
use snap::{load_gateway_document, prepare_gateway_document};
use std::{convert::Infallible, sync::Arc};

pub async fn init() -> anyhow::Result<Arc<Gate>> {
    std::sync::LazyLock::force(&routing::path::CONSOLE_PREFIX);
    let document = load_gateway_document().await?;
    let prepared = prepare_gateway_document(&document)?;
    let policies = crate::iam::authz::storage::load_policies_document().await?;
    let policies = crate::iam::authz::rules::compile_policy_snapshot(&policies.content)
        .map_err(|error| anyhow::anyhow!("Unable to load access-control policies: {error}"))?;
    let gate =
        Arc::new(Gate::from_document(Arc::new(use_store().clone()), prepared, policies).await?);
    // Shutdown stops it with the gateway's other background work.
    gate.resources.spawn(limits::prune_orphaned_quotas(
        crate::data::db::service(),
        gate.resources.shutdown.clone(),
    ));
    routing::warn_shared_origin(&gate.snapshot().core.graph, crate::conf::iam_hosts());
    metrics::register(&gate);
    Ok(gate)
}

pub async fn service(req: Request<Body>) -> Result<Response, Infallible> {
    let mut response = match request::handle_hyper(req).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    response
        .extensions_mut()
        .insert(crate::obs::telemetry::GatewayResponse);
    Ok(response)
}

#[cfg(test)]
mod tests;
