use crate::run_main_with_io;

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
