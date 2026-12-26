use crate::err::{ErrorCode, ErrorResponse};
use crate::gate::{
    request::RequestState,
    routing::path::{invalid_path, path_prefix_matches, replace_path},
    upstream::headers::apply_request_headers,
};
use ::http::Request;
use axum::body::Body;
use gate::graph::{HttpGraph, MiddlewareNode, RouterNode};
use std::borrow::Cow;

pub fn apply_middlewares(
    graph: &HttpGraph,
    router: &RouterNode,
    req: &mut Request<Body>,
    state: &mut RequestState,
    original_comparison: Option<&str>,
) -> Result<(), ErrorResponse> {
    for middleware_name in &router.middlewares {
        let middleware = graph.middlewares.get(middleware_name).ok_or_else(|| {
            ErrorResponse::new(ErrorCode::GatewayMiddlewareNotFound)
                .with_param("middleware", middleware_name.clone())
        })?;

        match middleware {
            MiddlewareNode::StripPrefix { prefixes } => {
                let comparison = if state.path == state.original_path {
                    Cow::Borrowed(original_comparison.unwrap_or(&state.path))
                } else {
                    gate::comparison_path(&state.path)
                };
                let Some(prefix) = prefixes
                    .iter()
                    .find(|prefix| path_prefix_matches(&comparison, prefix))
                else {
                    continue;
                };
                if prefix == "/" {
                    continue;
                }

                // Both forms have the same literal slashes, even when an
                // escape in the prefix changes its byte length.
                let end = state
                    .path
                    .match_indices('/')
                    .nth(prefix.matches('/').count())
                    .map_or(state.path.len(), |(index, _)| index);
                state.path.drain(..end);
                if state.path.is_empty() {
                    state.path.push('/');
                }
            }
            MiddlewareNode::AddPrefix { prefix } => {
                if prefix != "/" {
                    if state.path == "/" {
                        state.path.clear();
                    }
                    state.path.insert_str(0, prefix);
                }
            }
            MiddlewareNode::ReplacePathRegex {
                pattern,
                replacement,
            } => {
                let Cow::Owned(mut next) = pattern.replace_all(&state.path, replacement.as_str())
                else {
                    continue;
                };
                if !next.starts_with('/') {
                    next.insert(0, '/');
                }
                state.path = next;
            }
            MiddlewareNode::PreserveHost => {
                state.upstream_headers.preserve_host = true;
                continue;
            }
            MiddlewareNode::RequestHeaders { add, set, remove } => {
                apply_request_headers(req.headers_mut(), add, set, remove);
                continue;
            }
            MiddlewareNode::ResponseHeaders { add, set, remove } => {
                state.response_headers.add.extend(add.iter().cloned());
                state.response_headers.set.extend(set.iter().cloned());
                state.response_headers.remove.extend(remove.iter().cloned());
                continue;
            }
        }

        // Each subsequent rewrite also sees the canonical path.
        if let Cow::Owned(path) = gate::canonical_path(&state.path, router.allow_encoded_slashes)
            .map_err(|_| invalid_path())?
        {
            state.path = path;
        }
    }
    if state.path != state.original_path {
        replace_path(req, state.path.clone())?;
    }
    Ok(())
}
