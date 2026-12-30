use crate::run_main_with_io;

#[test]
fn dedicated_resolver_rejects_tcp_and_alternate_unix_sockets_exactly() {
    let expected = "DEDICATED_REDIS_REQUIRED: expected redis+unix:///run/mmu-stm/REDIS.SOCK";
    for address in [
        "redis://127.0.0.1:6379",
        "redis+unix:///tmp/other.sock",
        "redis+unix:///run/mmu-stm/OTHER.SOCK",
    ] {
        assert_eq!(
            crate::dedicated::resolve_dedicated_redis_addr_value(address),
            Err(expected.to_string())
        );
    }
}
#[test]
fn dedicated_resolver_accepts_only_canonical_endpoint() {
    let address = "redis+unix:///run/mmu-stm/REDIS.SOCK";
    assert_eq!(
        crate::dedicated::resolve_dedicated_redis_addr_value(address),
        Ok(address.to_string())
    );
}
#[test]
fn absent_dedicated_socket_attempts_bootstrap_without_system_redis() {
    let root = std::env::temp_dir().join(format!(
        "mmu_short_bootstrap_attempt_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let redis_dir = root.join("redis");
    let socket = redis_dir.join("REDIS.SOCK");
    let config = root.join("REDIS_CONF");
    let result = crate::dedicated::ensure_dedicated_redis_at(
        &format!("redis+unix://{}", socket.display()),
        &socket.to_string_lossy(),
        &redis_dir,
        &config,
        "/definitely/missing/redis-server",
    );
    assert!(
        redis_dir.is_dir(),
        "bootstrap must create its private directory"
    );
    let error = result.expect_err("missing bootstrap binary must fail");
    assert!(error.starts_with("DEDICATED_REDIS_REQUIRED: cannot spawn redis-server:"));
    std::fs::remove_dir_all(root).ok();
}
#[test]
fn startup_failure_is_silent_before_jsonrpc_stdout() {
    let mut stdout = Vec::new();
    let input = std::io::Cursor::new(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n".to_vec(),
    );
    let error = run_main_with_io(
        input,
        &mut stdout,
        "redis://127.0.0.1:6379",
        std::env::temp_dir().join("mmu_short_startup_failure_test"),
        || panic!("bootstrap must not run for a rejected endpoint"),
    )
    .expect_err("system Redis must be rejected before JSON-RPC startup");
    assert!(
        error.to_string().starts_with("DEDICATED_REDIS_REQUIRED:"),
        "unexpected startup error: {error}"
    );
    assert!(
        stdout.is_empty(),
        "preflight failure emitted stdout bytes: {:?}",
        stdout
    );
}
