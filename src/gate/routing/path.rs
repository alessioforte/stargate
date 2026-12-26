use crate::{
    conf::{apps::console_app_base_path, hosts::IamHost},
    err::{ErrorCode, ErrorResponse},
    obs::telemetry::HttpRequestTelemetry,
};
use axum::extract::Request;
use gate::{canonical_path, graph::PathPredicate};
use http::{Uri, uri::PathAndQuery};
use std::borrow::Cow;

/// Keep the request URI canonical. Return a separate comparison string only
/// when routing needs a different spelling of the path.
pub(in crate::gate) fn prepare_path(req: &mut Request) -> Result<Option<String>, ErrorResponse> {
    // Defer %2F admission until the canonical path has selected a router.
    if let Cow::Owned(path) = canonical_path(req.uri().path(), true).map_err(|_| invalid_path())? {
        if let Some(telemetry) = req.extensions().get::<HttpRequestTelemetry>() {
            telemetry.record_path(&path);
        }
        // IAM dispatch has already run on the original URI. A decoded control-plane
        // path on the same host is reserved even on a gateway-only listener.
        if req.extensions().get::<IamHost>().is_some()
            && (path_prefix_matches(&path, "/admin")
                || path_prefix_matches(&path, &console_app_base_path()))
        {
            return Err(ErrorResponse::new(ErrorCode::GatewayRouteNotFound));
        }
        replace_path(req, path)?;
    }

    Ok(match gate::comparison_path(req.uri().path()) {
        Cow::Borrowed(_) => None,
        Cow::Owned(path) => Some(path),
    })
}

pub(in crate::gate) fn replace_path(
    req: &mut Request,
    mut path: String,
) -> Result<(), ErrorResponse> {
    if let Some(query) = req.uri().query() {
        path.push('?');
        path.push_str(query);
    }
    let mut parts = req.uri().clone().into_parts();
    parts.path_and_query = Some(PathAndQuery::try_from(path).map_err(|_| invalid_path())?);
    *req.uri_mut() = Uri::from_parts(parts).map_err(|_| invalid_path())?;
    Ok(())
}

pub(in crate::gate) fn invalid_path() -> ErrorResponse {
    ErrorResponse::new(ErrorCode::GatewayPathInvalid)
}

pub(in crate::gate) fn path_matches(predicate: &PathPredicate, path: &str) -> bool {
    match predicate {
        PathPredicate::Exact { comparison, .. } => path == comparison,
        PathPredicate::Prefix(expected) => path_prefix_matches(path, expected),
        PathPredicate::Template(template) => template.matches(path),
        PathPredicate::Regex(expected) => expected.is_match(path),
    }
}

pub(in crate::gate) fn path_prefix_matches(path: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return path.starts_with('/');
    }

    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_paths_match_on_segment_boundaries() {
        for (path, prefix, expected) in [
            ("/users/42", "/users", true),
            ("/users2", "/users", false),
            ("/", "/", true),
            ("/users/", "/users", true),
        ] {
            assert_eq!(path_prefix_matches(path, prefix), expected);
        }
    }
}
