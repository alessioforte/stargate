use super::*;
use std::path::PathBuf;

fn temporary_pem(contents: &[u8]) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "stargate-oauth-client-ca-{}.pem",
        ulid::Ulid::generate()
    ));
    std::fs::write(&path, contents).expect("write temporary PEM");
    path
}

#[test]
fn a_missing_ca_file_is_an_error_with_the_variable_name() {
    let path = std::env::temp_dir().join(format!(
        "stargate-missing-oauth-client-ca-{}.pem",
        ulid::Ulid::generate()
    ));
    let error = build_client_with(Some(path.as_os_str()), "").unwrap_err();
    assert!(error.contains(CA_FILE_ENV), "{error}");
}

#[test]
fn an_invalid_or_empty_bundle_is_an_error() {
    for contents in [&b"not a certificate"[..], &b""[..]] {
        let path = temporary_pem(contents);
        let error = build_client_with(Some(path.as_os_str()), "").unwrap_err();
        assert!(error.contains(CA_FILE_ENV), "{error}");
        std::fs::remove_file(path).ok();
    }
}

#[test]
fn a_pem_with_invalid_der_names_the_variable_and_the_cause() {
    let path = temporary_pem(b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n");
    let error = build_client_with(Some(path.as_os_str()), "").unwrap_err();
    let path = path.to_string_lossy().to_string();
    assert!(error.contains(CA_FILE_ENV), "{error}");
    assert!(error.contains(&path), "{error}");
    assert!(error.contains("BadEncoding"), "{error}");
    std::fs::remove_file(path).ok();
}

pub(in crate::iam::oidc) fn client(allowed_ips: &str) -> EndpointClient {
    build_client_with(None, allowed_ips).unwrap()
}

pub(in crate::iam::oidc) struct Server {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Leaves the connection open so a bounded consumer must stop before EOF.
pub(in crate::iam::oidc) async fn serve(address: &str, response: Vec<u8>) -> Server {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind(address).await.unwrap();
    let url = format!("http://{}/endpoint", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let byte = stream.read_u8().await.unwrap();
            request.push(byte);
            if request.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let _ = stream.write_all(&response).await;
        std::future::pending::<()>().await;
    });
    Server { url, task }
}

#[test]
fn an_invalid_allow_list_stops_initialization() {
    const CHILD: &str = "STARGATE_TEST_OAUTH_INVALID_ALLOW_LIST";
    if std::env::var_os(CHILD).is_some() {
        assert!(init().unwrap_err().contains(ALLOW_IPS_ENV));
        return;
    }
    let output = crate::conf::child_test::run(
        "iam::oidc::http_client::tests::an_invalid_allow_list_stops_initialization",
        |command| {
            command
                .env(CHILD, "1")
                .env(ALLOW_IPS_ENV, "127.0.0.1,invalid")
                .env_remove(CA_FILE_ENV);
        },
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[tokio::test]
async fn literals_and_dns_loopback_are_blocked_without_exceptions() {
    let client = client("");
    for uri in [
        "https://10.0.0.1/jwks",
        "https://2130706433/jwks",
        "https://0x7f000001/jwks",
        "https://127.1/jwks",
        "http://127.0.0.1/jwks",
        "http://[::1]:3000/logout",
        "https://[::ffff:127.0.0.1]/jwks",
    ] {
        assert!(
            client
                .request(reqwest::Method::GET, uri)
                .unwrap_err()
                .contains("blocked"),
            "{uri}"
        );
    }
    let error = client
        .request(reqwest::Method::GET, "http://localhost:3000/jwks")
        .unwrap()
        .send()
        .await
        .unwrap_err();
    assert!(
        error_chain(&error).contains("blocked"),
        "{}",
        error_chain(&error)
    );
}

#[tokio::test]
async fn redirects_are_returned_without_contacting_the_destination() {
    let server = serve(
        "127.0.0.1:0",
        b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/\r\nContent-Length: 0\r\n\r\n"
            .to_vec(),
    )
    .await;
    let response = client("127.0.0.1")
        .request(reqwest::Method::GET, &server.url)
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
}

#[tokio::test]
async fn the_connector_uses_the_checked_dns_answer_without_resolving_again() {
    use reqwest::dns::{Addrs, Name, Resolve, Resolving};
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct ChangingResolver(Arc<AtomicUsize>);
    impl Resolve for ChangingResolver {
        fn resolve(&self, _: Name) -> Resolving {
            let ip = if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                "127.0.0.1:0"
            } else {
                "127.0.0.2:0"
            };
            Box::pin(async move { Ok(Box::new(vec![ip.parse().unwrap()].into_iter()) as Addrs) })
        }
    }
    let server = serve(
        "127.0.0.1:0",
        b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec(),
    )
    .await;
    let calls = Arc::new(AtomicUsize::new(0));
    let client =
        build_client_with_resolver(None, "127.0.0.1", Arc::new(ChangingResolver(calls.clone())))
            .unwrap();
    let uri = server.url.replace("127.0.0.1", "localhost");
    let response = client
        .request(reqwest::Method::GET, &uri)
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::NO_CONTENT);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(response);
    // A new connection rechecks DNS and rejects the now-unauthorized answer.
    let error = client
        .request(reqwest::Method::GET, &uri)
        .unwrap()
        .header("Connection", "close")
        .send()
        .await
        .unwrap_err();
    assert!(
        error_chain(&error).contains("blocked"),
        "{}",
        error_chain(&error)
    );
}

#[tokio::test]
async fn environment_proxies_cannot_bypass_destination_checks() {
    const CHILD: &str = "STARGATE_TEST_OAUTH_PROXY";
    if std::env::var_os(CHILD).is_some() {
        let server = serve("127.0.0.1:0", b"HTTP/1.1 204 No Content\r\n\r\n".to_vec()).await;
        let response = client("127.0.0.1")
            .request(reqwest::Method::GET, &server.url)
            .unwrap()
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NO_CONTENT);
        let error = client("")
            .request(reqwest::Method::GET, "http://localhost:3000/endpoint")
            .unwrap()
            .send()
            .await
            .unwrap_err();
        assert!(error_chain(&error).contains("blocked"));
        return;
    }
    let output = crate::conf::child_test::run(
        "iam::oidc::http_client::tests::environment_proxies_cannot_bypass_destination_checks",
        |command| {
            command
                .env(CHILD, "1")
                .env("HTTP_PROXY", "http://127.0.0.1:1")
                .env("ALL_PROXY", "http://127.0.0.1:1")
                .env("NO_PROXY", "");
        },
    );
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn blocked_destinations_are_identified_by_type_through_error_sources() {
    #[derive(Debug, thiserror::Error)]
    #[error("wrapped destination failure")]
    struct Wrapped(#[source] Box<dyn std::error::Error + Send + Sync>);

    let blocked = BlockedDestination;
    assert!(is_blocked(&blocked));
    let wrapped = Wrapped(Box::new(Wrapped(Box::new(blocked))));
    assert!(is_blocked(&wrapped));
    // Matching text alone must not suppress a retry for an unrelated failure.
    let unrelated = std::io::Error::other(BlockedDestination.to_string());
    assert!(!is_blocked(&unrelated));
}
