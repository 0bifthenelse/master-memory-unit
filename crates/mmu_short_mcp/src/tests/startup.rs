use super::*;
use crate::{json, run_main_with_io};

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

#[test]
fn handler_answers_list_and_recovers_across_redis_restart() {
    let (mut handler, mut server, memory_root) = temp_handler();
    let put = json!({
        "name": "short_put",
        "arguments": {"namespace": "ns1", "key": "k1", "content": "v", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &put).unwrap();

    server.stop();
    let init = handler.handle_request("initialize", &json!({})).unwrap();
    assert_eq!(init["protocolVersion"], PROTOCOL_VERSION);
    let listed = handler.handle_request("tools/list", &json!({})).unwrap();
    assert!(listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "short_get"));

    let get = json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "k1"}});
    let failed = handler.handle_request("tools/call", &get).unwrap();
    assert_eq!(failed["isError"], true);
    let text = failed["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("SHORT_MEMORY_UNAVAILABLE: "), "{text}");

    server.restart();
    let put_result = handler.handle_request("tools/call", &put).unwrap();
    assert_eq!(put_result["isError"], false);
    let answered = handler.handle_request("tools/call", &get).unwrap();
    assert_eq!(answered["isError"], false);

    std::fs::remove_dir_all(&memory_root).ok();
}
