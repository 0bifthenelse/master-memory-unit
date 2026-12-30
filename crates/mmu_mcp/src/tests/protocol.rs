//! JSON-RPC protocol, tool listing and stdio framing.
use super::temp_handler;
use crate::{PROTOCOL_VERSION, SERVER_NAME};
use serde_json::{json, Value};

#[test]
fn initialize_returns_protocol_and_server_info() {
    let (mut handler, dir) = temp_handler();
    let result = handler.handle_request("initialize", &json!({})).unwrap();
    assert_eq!(result["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn tools_list_includes_expected_tool_names() {
    let (mut handler, dir) = temp_handler();
    let result = handler.handle_request("tools/list", &json!({})).unwrap();
    let names: Vec<String> = result["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for expected in [
        "memory_list",
        "memory_search",
        "memory_read",
        "memory_write",
        "memory_context_pack",
        "memory_move",
        "memory_delete",
        "memory_restore",
        "memory_prune_empty",
        "memory_history",
        "memory_leak_audit",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "missing tool {expected}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn unknown_method_returns_json_rpc_error() {
    let (mut handler, dir) = temp_handler();
    let err = handler
        .handle_request("nonexistent/method", &json!({}))
        .unwrap_err();
    assert_eq!(err.0, -32601);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn newline_delimited_jsonrpc_framing_round_trips() {
    let (mut handler, dir) = temp_handler();
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
    let mut response = Vec::new();
    mmu_core::rpc::answer_line(
        &request.to_string(),
        &mut response,
        &mut |method, params| handler.handle_request(method, params),
    )
    .unwrap();
    let parsed: Value = serde_json::from_slice(&response).unwrap();
    assert_eq!(parsed["id"], 1);
    assert_eq!(parsed["result"]["serverInfo"]["name"], SERVER_NAME);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn notification_without_id_produces_no_response() {
    let (mut handler, dir) = temp_handler();
    let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let mut response = Vec::new();
    mmu_core::rpc::answer_line(
        &notification.to_string(),
        &mut response,
        &mut |method, params| handler.handle_request(method, params),
    )
    .unwrap();
    assert!(response.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn full_stdio_loop_processes_multiple_lines() {
    let (mut handler, dir) = temp_handler();
    let input = format!(
        "{}\n{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
    );
    let mut output = Vec::new();
    mmu_core::rpc::serve_stdio(input.as_bytes(), &mut output, &mut |method, params| {
        handler.handle_request(method, params)
    })
    .unwrap();
    let output_str = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = output_str.lines().collect();
    assert_eq!(lines.len(), 2);
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["id"], 1);
    std::fs::remove_dir_all(&dir).ok();
}
