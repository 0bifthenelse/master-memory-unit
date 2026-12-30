use super::*;
use crate::{json, short_activity_for_success};

#[test]
fn initialize_returns_protocol_and_server_info() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let result = handler.handle_request("initialize", &json!({})).unwrap();
    assert_eq!(result["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
}
#[test]
fn tools_list_includes_expected_tool_names() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let result = handler.handle_request("tools/list", &json!({})).unwrap();
    let names: Vec<String> = result["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for expected in [
        "short_put",
        "short_get",
        "short_delete",
        "short_touch",
        "short_list",
        "short_stats",
        "short_append",
        "short_cleanup",
        "short_promote",
        "short_search",
        "short_context_get",
        "short_context_put",
        "short_context_build",
        "short_invalidate",
        "short_lock",
        "short_unlock",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "missing tool {expected}"
        );
    }
}
#[test]
fn newline_delimited_jsonrpc_framing_round_trips() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
    let response = mmu_core::rpc::answer_line(&request.to_string(), &mut |method, params| {
        handler.handle_request(method, params)
    })
    .unwrap();
    let parsed: Value = serde_json::from_str(&response).unwrap();
    assert_eq!(parsed["id"], 1);
    assert_eq!(parsed["result"]["serverInfo"]["name"], SERVER_NAME);
}
#[test]
fn successful_short_reads_and_writes_emit_visual_io() {
    let read = short_activity_for_success("short_get", &json!({}), &json!({}));
    assert_eq!(read, vec![(ActivityEventType::Read, String::new())]);
    let write = short_activity_for_success("short_put", &json!({}), &json!({}));
    assert_eq!(write, vec![(ActivityEventType::Write, String::new())]);
    assert!(short_activity_for_success("short_stats", &json!({}), &json!({})).is_empty());
}
#[test]
fn short_promotion_preserves_the_persistent_lane_path() {
    let events = short_activity_for_success(
        "short_promote",
        &json!({}),
        &json!({"persistent_path": "plans/PROMOTED"}),
    );
    assert_eq!(
        events,
        vec![(ActivityEventType::Write, "plans/PROMOTED".to_string())]
    );
}
