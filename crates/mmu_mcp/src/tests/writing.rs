//! Write, append, update and normalization tests.
use super::{call_payload, temp_handler};
use serde_json::{json, Value};

#[test]
fn duplicate_write_is_rejected() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {
            "path": "a/RECORD",
            "summary": "S",
            "content": "C",
            "agent": "agent:test"
        }
    });
    let first = handler.handle_request("tools/call", &write_call).unwrap();
    assert_eq!(first["isError"], false);
    let second = handler.handle_request("tools/call", &write_call).unwrap();
    assert_eq!(second["isError"], true);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn append_concatenates_content_and_bumps_revision() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "HELLO", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let append_call = json!({
        "name": "memory_append",
        "arguments": {"path": "a/RECORD", "expected_revision": 1, "text": " WORLD", "agent": "agent:test"}
    });
    let result = handler.handle_request("tools/call", &append_call).unwrap();
    assert_eq!(result["isError"], false);

    let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    let text = read_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "HELLO WORLD");
    assert_eq!(parsed["revision"], 2);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn update_replaces_content_under_matching_revision() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "tags": ["EXISTING_TAG"], "content": "V1", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let update_call = json!({
        "name": "memory_update",
        "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "V2", "agent": "agent:test"}
    });
    let result = handler.handle_request("tools/call", &update_call).unwrap();
    assert_eq!(result["isError"], false);

    let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    let text = read_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "V2");
    assert_eq!(parsed["revision"], 2);
    assert_eq!(parsed["tags"], json!(["EXISTING_TAG"]));
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn update_replaces_tags_under_matching_revision() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "tags": ["EXISTING_TAG"], "content": "V1", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let update_call = json!({
        "name": "memory_update",
        "arguments": {
            "path": "a/RECORD",
            "expected_revision": 1,
            "content": "V2",
            "tags": ["TODO_ITEM"],
            "agent": "agent:test"
        }
    });
    let result = handler.handle_request("tools/call", &update_call).unwrap();
    assert_eq!(result["isError"], false);

    let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    let text = read_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "V2");
    assert_eq!(parsed["revision"], 2);
    assert_eq!(parsed["tags"], json!(["TODO_ITEM"]));
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn update_with_stale_revision_reports_conflict_without_overwriting() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "ORIGINAL", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let stale_update = json!({
        "name": "memory_update",
        "arguments": {"path": "a/RECORD", "expected_revision": 99, "content": "CLOBBER", "agent": "agent:test"}
    });
    let result = handler.handle_request("tools/call", &stale_update).unwrap();
    assert_eq!(result["isError"], true);
    let message = result["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("revision conflict"));
    assert!(message.contains("current revision is 1"));

    let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    let text = read_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "ORIGINAL");
    assert_eq!(parsed["revision"], 1);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn mixed_case_content_round_trips_unchanged() {
    let (mut handler, dir) = temp_handler();
    let written = call_payload(
        &mut handler,
        "memory_write",
        json!({"path": "a/RECORD", "summary": "Mixed Summary", "content": "Hello World - Café", "agent": "agent:test"}),
    );
    assert_eq!(written["normalization"]["changed"], false);
    let read = call_payload(&mut handler, "memory_read", json!({"path": "a/RECORD"}));
    assert_eq!(read["content"], "Hello World - Café");
    assert_eq!(read["summary"], "Mixed Summary");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn path_case_is_fixed_and_invalid_names_get_a_suggestion() {
    let (mut handler, dir) = temp_handler();
    let failed = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_write", "arguments": {"path": "Project/Equilibrium/route note", "summary": "S", "content": "Flash cursor fix", "agent": "agent:test", "tags": ["Fix"]}}),
            )
            .unwrap();
    assert_eq!(failed["isError"], true);
    let text = failed["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("suggested_path=project/equilibrium/ROUTE_NOTE"),
        "{text}"
    );
    let written = call_payload(
        &mut handler,
        "memory_write",
        json!({"path": "Project/Equilibrium/Route_Note", "summary": "S", "content": "Flash cursor fix", "agent": "agent:test", "tags": ["Fix"]}),
    );
    assert_eq!(written["path"], "project/equilibrium/ROUTE_NOTE");
    let hits = call_payload(
        &mut handler,
        "memory_search",
        json!({"query": "equilibrium", "namespace_filter": "Project/Equilibrium", "include_content": true, "tag_filter": "FIX"}),
    );
    assert_eq!(hits["hits"][0]["path"], "project/equilibrium/ROUTE_NOTE");
    assert_eq!(hits["hits"][0]["content"], "Flash cursor fix");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn oversized_write_and_append_are_rejected() {
    let (mut handler, dir) = temp_handler();
    let big = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_write", "arguments": {"path": "a/BIG", "summary": "S", "content": "x".repeat(2100), "agent": "agent:test"}}),
            )
            .unwrap();
    assert_eq!(big["isError"], true);
    assert!(big["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("RECORD_TOO_LARGE:"));
    assert!(!dir.join("a/BIG").exists());

    call_payload(
        &mut handler,
        "memory_write",
        json!({"path": "a/NEAR", "summary": "S", "content": "x".repeat(1990), "agent": "agent:test"}),
    );
    let append = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_append", "arguments": {"path": "a/NEAR", "expected_revision": 1, "text": "y".repeat(20), "agent": "agent:test"}}),
            )
            .unwrap();
    assert_eq!(append["isError"], true);
    assert!(append["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("RECORD_TOO_LARGE:"));
    let read = call_payload(
        &mut handler,
        "memory_read",
        json!({"path": "a/NEAR", "metadata_only": true}),
    );
    assert_eq!(read["revision"], 1);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn normalizes_em_dash_content_on_write() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "ALPHA \u{2014} BETA", "agent": "agent:test"}
    });
    let result = handler.handle_request("tools/call", &write_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["normalization"]["literal_u2014_count"], 1);
    let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    let read_text = read_result["content"][0]["text"].as_str().unwrap();
    let read_parsed: Value = serde_json::from_str(read_text).unwrap();
    assert_eq!(read_parsed["content"], "ALPHA - BETA");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn normalizes_update_content_and_bumps_revision() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "ORIGINAL", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let update_call = json!({
        "name": "memory_update",
        "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "lowercase not allowed", "agent": "agent:test"}
    });
    let update_result = handler.handle_request("tools/call", &update_call).unwrap();
    assert_eq!(update_result["isError"], false);
    let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let after_result = handler.handle_request("tools/call", &read_call).unwrap();
    let after_text = after_result["content"][0]["text"].as_str().unwrap();
    let after_parsed: Value = serde_json::from_str(after_text).unwrap();
    assert_eq!(after_parsed["revision"], 2);
    assert_eq!(after_parsed["content"], "lowercase not allowed");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn accepted_uppercase_markdown_content_persists_unchanged() {
    let (mut handler, dir) = temp_handler();
    let md = "# HEADING\n\n- ITEM\n\n> QUOTE\n";
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": md, "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();
    let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    let text = read_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"].as_str().unwrap(), md);
    std::fs::remove_dir_all(&dir).ok();
}
