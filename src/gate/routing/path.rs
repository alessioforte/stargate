use crate::{
    conf::{apps::console_app_base_path, hosts::IamHost},
    err::{ErrorCode, ErrorResponse},
    obs::telemetry::HttpRequestTelemetry,
};
use axum::extract::Request;
use gate::{canonical_path, graph::PathPredicate};
use http::{Uri, uri::PathAndQuery};
use std::borrow::Cow;

pub(in crate::gate) fn prepare_path(req: &mut Request) -> Result<(), ErrorResponse> {
    // Defer %2F admission until the canonical path has selected a router.
    let Cow::Owned(path) = canonical_path(req.uri().path(), true).map_err(|_| invalid_path())?
    else {
        return Ok(());
    };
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
    replace_path(req, path)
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
        PathPredicate::Exact(expected) => path == expected,
        PathPredicate::Prefix(expected) => path_prefix_matches(path, expected),
        PathPredicate::Template(expected) => template_matches(expected, path),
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

fn template_matches(template: &str, path: &str) -> bool {
    let mut templates = path_segments(template);
    let mut paths = path_segments(path);
    loop {
        match (templates.next(), paths.next()) {
            (None, None) => return true,
            (Some(template), Some(path)) if is_template_segment(template) || template == path => {}
            _ => return false,
        }
    }
}

fn is_template_segment(segment: &str) -> bool {
    segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2
}

fn path_segments(path: &str) -> impl Iterator<Item = &str> {
    (path != "/")
        .then(|| path.trim_start_matches('/').split('/'))
        .into_iter()
        .flatten()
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
        for (template, path, expected) in [
            ("/users/{id}", "/users/42", true),
            ("/users/{id}", "/users/42/", false),
            ("/users/{id}", "/users/", true),
            ("/users/{}", "/users/42", false),
            ("/", "/", true),
            ("/users/{id}/", "/users/42/", true),
        ] {
            assert_eq!(template_matches(template, path), expected);
        }
    }
}
