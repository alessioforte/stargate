#[path = "../../../crates/store/tests/support/loss_proxy.rs"]
mod loss_proxy;

#[tokio::test]
#[ignore = "requires isolated REDIS_PREFIX_TEST_URL"]
async fn invalidate_retry_uses_a_fresh_generation() {
    const CHILD: &str = "STARGATE_TEST_INVALIDATION_RETRY";
    if std::env::var_os(CHILD).is_some() {
        crate::data::store::init().await.unwrap();
        crate::iam::sess::registry::revoke_all_sessions("invalidation-retry-user")
            .await
            .unwrap();
        return;
    }
    let client = redis::Client::open(std::env::var("REDIS_PREFIX_TEST_URL").unwrap()).unwrap();
    let proxy = loss_proxy::LossProxy::new(client.get_connection_info()).unwrap();
    proxy.arm("EVAL", 1);
    let mut url = url::Url::parse(&std::env::var("REDIS_URL").unwrap()).unwrap();
    url.set_host(Some("127.0.0.1")).unwrap();
    url.set_port(Some(proxy.port())).unwrap();
    let output = crate::conf::child_test::run(
        "iam::cleanup::redis_tests::invalidate_retry_uses_a_fresh_generation",
        |command| {
            command
                .env(CHILD, "1")
                .env("REDIS_URL", url.as_str())
                .env("REDIS_MODE", "standalone")
                .env("REDIS_WAIT_REPLICAS", "0");
        },
    );
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(proxy.hits(), 1);
    let generations = proxy.generations();
    assert_eq!(generations.len(), 2);
    assert_ne!(
        generations[0], generations[1],
        "a reconnect must never restore the generation sent on the lost socket"
    );
}
