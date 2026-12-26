use super::{
    Plane, PlaneSet, config, read_response, response_body, response_status, spawn_listener,
    test_support,
};
use axum::{Router, body::Body, extract::Request, response::Response};
use serde_json::json;
use std::sync::Arc;
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinHandle,
};
use tokio_tungstenite::{connect_async, tungstenite::Error};

pub(super) async fn recording_upstream()
-> (String, mpsc::UnboundedReceiver<http::Uri>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (observed, paths) = mpsc::unbounded_channel();
    let upstream = Router::new().fallback(move |mut request: Request| {
        let observed = observed.clone();
        async move {
            observed.send(request.uri().clone()).unwrap();
            if hyper_tungstenite::is_upgrade_request(&request) {
                let (response, upgrade) = hyper_tungstenite::upgrade(&mut request, None).unwrap();
                tokio::spawn(async move {
                    upgrade.await.unwrap().close(None).await.unwrap();
                });
                return response.map(Body::new);
            }
            Response::new(Body::empty())
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    (url, paths, server)
}

async fn protected_path(url: &str, matcher: serde_json::Value) -> super::RunningListeners {
    let mut raw = serde_json::to_value(config(url)).unwrap();
    let http = &mut raw["http"];
    http["policies"]["login"] = json!({"kind":"auth", "strategies":["jwt"]});
    http["routers"]["members"] = json!({
        "priority":1, "match":{"path":matcher}, "policies":["login"], "service":"backend"
    });
    let gate = Arc::new(test_support::gate(serde_json::from_value(raw).unwrap()));
    spawn_listener("gateway", PlaneSet::of(Plane::Gateway), gate).await
}

#[tokio::test]
async fn literal_and_encoded_utf8_paths_share_the_same_policy() {
    let (url, mut paths, server) = recording_upstream().await;
    for prefix in ["/caff%C3%A8", "/caffè"] {
        let gateway = protected_path(&url, json!({"prefix":prefix})).await;
        let address = gateway.addresses[0];
        for path in ["/caffè/x", "/caff%C3%A8/x"] {
            assert_eq!(super::status(address, path).await, 401, "{prefix} {path}");
        }
        assert!(paths.is_empty());
        assert_eq!(super::status(address, "/thé/x").await, 200);
        assert_eq!(paths.try_recv().unwrap(), "/th%C3%A9/x");
        gateway.stop().await;
    }
    server.abort();
}

#[tokio::test]
async fn every_path_matcher_applies_the_same_policy_to_printable_escapes() {
    let (url, mut paths, server) = recording_upstream().await;
    for (prefix, encoded) in [("/@scope", "/%40scope/x"), ("/a:b", "/a%3Ab/x")] {
        for matcher in [
            json!({"prefix":prefix}),
            json!({"exact":format!("{prefix}/x")}),
            json!({"template":format!("{prefix}/{{id}}")}),
            json!({"regex":format!("^{prefix}/.+$")}),
        ] {
            let gateway = protected_path(&url, matcher.clone()).await;
            let address = gateway.addresses[0];
            assert_eq!(super::status(address, encoded).await, 401, "{matcher}");
            let error = connect_async(format!("ws://{address}{encoded}"))
                .await
                .unwrap_err();
            assert!(
                matches!(error, Error::Http(ref response) if response.status() == 401),
                "{matcher}: {error}"
            );
            assert!(paths.is_empty());
            assert_eq!(super::status(address, "/public").await, 200);
            assert_eq!(paths.try_recv().unwrap(), "/public");
            gateway.stop().await;
        }
    }
    server.abort();
}

#[tokio::test]
async fn http_and_websocket_use_the_same_path_rules() {
    let (url, mut paths, server) = recording_upstream().await;
    let mut raw = serde_json::to_value(config(&url)).unwrap();
    let http = &mut raw["http"];
    http["policies"]["login"] = json!({"kind":"auth", "strategies":["jwt"]});
    http["routers"]["resources"] = json!({
        "priority": 1, "match":{"path":{"prefix":"/resources"}},
        "service":"backend", "policies":["login"]
    });
    http["routers"]["single"] = json!({
        "priority": 1, "match":{"path":{"exact":"/a%2Fb"}},
        "service":"backend", "allow_encoded_slashes":true, "policies":["login"]
    });
    http["routers"]["ids"] = json!({
        "priority": 1, "match":{"path":{"regex":"^/(projects|x)/"}},
        "service":"backend", "allow_encoded_slashes":true
    });
    http["middlewares"]["static"] = json!({
        "kind":"replace_path_regex", "pattern":"^/files(.*)$", "replacement":"/static/$1"
    });
    http["routers"]["files"] = json!({
        "priority": 1, "match":{"path":{"regex":"^/files"}},
        "service":"backend", "middlewares":["static"], "policies":["login"]
    });
    http["middlewares"]["join"] = json!({
        "kind":"replace_path_regex", "pattern":"^/join/", "replacement":"/projects/a%2f"
    });
    http["routers"]["join"] = json!({
        "priority": 1, "match":{"path":{"prefix":"/join"}},
        "service":"backend", "middlewares":["join"]
    });
    let gate = Arc::new(test_support::gate(serde_json::from_value(raw).unwrap()));
    let gateway = spawn_listener("gateway", PlaneSet::of(Plane::Gateway), gate).await;
    let address = gateway.addresses[0];

    for (path, expected) in [
        ("/a/../b", 400),
        ("/a/%2e%2e/b", 400),
        ("/a/.%2E/b", 400),
        ("/a/..%2fb", 400),
        ("/a/%2e%2e%2fb", 400),
        ("//a/b", 400),
        ("/a%2fc", 400),
        ("/a%2Fb", 401),
        ("/%2fa/b", 400),
        ("/./a/b", 400),
        ("/a/..;p/b", 400),
        ("/a/.%3bp/b", 400),
        ("/a%5cb", 400),
        ("/a\\b", 400),
        ("/a/%", 400),
        ("/x/..%2Fy", 400),
        ("/files../x", 400),
        ("/files/x", 400),
        ("/join/b", 400),
        ("/%72esources/one", 401),
    ] {
        for method in ["GET", "POST", "DELETE"] {
            let mut socket = TcpStream::connect(address).await.unwrap();
            socket
                .write_all(
                    format!(
                        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let response = read_response(&mut socket).await;
            assert_eq!(
                response_status(&response),
                expected,
                "{method} {path}: {response}"
            );
            if expected == 400 {
                let error: serde_json::Value =
                    serde_json::from_str(response_body(&response)).unwrap();
                assert_eq!(error["code"], "gateway.path_invalid", "{method} {path}");
            }
        }
        let error = connect_async(format!("ws://{address}{path}"))
            .await
            .unwrap_err();
        let Error::Http(response) = error else {
            panic!("{path}: {error}")
        };
        assert_eq!(response.status(), expected, "WebSocket {path}");
    }
    assert!(paths.is_empty());

    for (input, expected) in [
        ("/projects/a%2Fb", "/projects/a%2Fb"),
        ("/a%252Fb", "/a%252Fb"),
        ("/%70rojects/a%2fb?x=%2f%61", "/projects/a%2Fb?x=%2f%61"),
        ("/a%20b%3a/%c3%a8/", "/a%20b%3A/%C3%A8/"),
        ("/a;p=1/", "/a;p=1/"),
    ] {
        assert_eq!(super::status(address, input).await, 200);
        assert_eq!(paths.try_recv().unwrap(), expected);
        let (_socket, response) = connect_async(format!("ws://{address}{input}"))
            .await
            .unwrap();
        assert_eq!(response.status(), 101);
        assert_eq!(paths.try_recv().unwrap(), expected);
    }
    gateway.stop().await;
    server.abort();
}
