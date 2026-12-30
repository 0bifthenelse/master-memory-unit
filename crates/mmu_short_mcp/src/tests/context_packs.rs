use super::*;
use crate::json;

#[test]
fn context_get_and_put_round_trip_an_opaque_blob() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let put_call = json!({
        "name": "short_context_put",
        "arguments": {"cache_key": "abc123", "content": "cached pack blob", "agent": "agent:test"}
    });
    let put_result = handler.handle_request("tools/call", &put_call).unwrap();
    assert_eq!(put_result["isError"], false);

    let get_call = json!({"name": "short_context_get", "arguments": {"cache_key": "abc123"}});
    let get_result = handler.handle_request("tools/call", &get_call).unwrap();
    assert_eq!(get_result["isError"], false);
    let text = get_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "cached pack blob");
}
#[test]
fn context_get_missing_key_reports_error() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let get_call = json!({"name": "short_context_get", "arguments": {"cache_key": "nonexistent"}});
    let result = handler.handle_request("tools/call", &get_call).unwrap();
    assert_eq!(result["isError"], true);
}
#[test]
fn context_build_reports_miss_then_hit_on_repeat_query() {
    let (mut handler, _server, memory_root) = temp_handler();
    register_search_tree_walk_root(&memory_root);
    let store = MemoryStore::open(&memory_root).unwrap();
    let record = MemoryRecord::new(
        "blockchain/security/audit/REENTRANCY".to_string(),
        "agent:test".to_string(),
        "REENTRANCY NOTES".to_string(),
        vec!["security".to_string()],
        "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE".to_string(),
    );
    store
        .write_record_atomic(Path::new("blockchain/security/audit/REENTRANCY"), &record)
        .unwrap();

    let build_call = json!({
        "name": "short_context_build",
        "arguments": {"query": "reentrancy withdraw", "max_tokens": 500}
    });
    let first = handler.handle_request("tools/call", &build_call).unwrap();
    assert_eq!(first["isError"], false);
    let first_text = first["content"][0]["text"].as_str().unwrap();
    let first_parsed: Value = serde_json::from_str(first_text).unwrap();
    assert_eq!(first_parsed["cache_status"], "miss");
    assert!(!first_parsed["chunks"].as_array().unwrap().is_empty());

    let second = handler.handle_request("tools/call", &build_call).unwrap();
    let second_text = second["content"][0]["text"].as_str().unwrap();
    let second_parsed: Value = serde_json::from_str(second_text).unwrap();
    assert_eq!(second_parsed["cache_status"], "hit");
    assert_eq!(second_parsed["cache_key"], first_parsed["cache_key"]);
    assert_eq!(search_tree_walk_count(&memory_root), 1);

    unregister_search_tree_walk_root(&memory_root);
    std::fs::remove_dir_all(&memory_root).ok();
}
#[test]
fn context_build_reuses_persisted_snapshot_after_handler_restart() {
    let (mut handler, server, memory_root) = temp_handler();
    register_search_tree_walk_root(&memory_root);
    let store = MemoryStore::open(&memory_root).unwrap();
    let record = MemoryRecord::new(
        "blockchain/security/audit/RESTART".to_string(),
        "agent:test".to_string(),
        "RESTART SNAPSHOT".to_string(),
        vec!["recovery".to_string()],
        "PERSISTED SEARCH SNAPSHOT".to_string(),
    );
    store
        .write_record_atomic(Path::new("blockchain/security/audit/RESTART"), &record)
        .unwrap();
    let build_call = json!({
        "name": "short_context_build",
        "arguments": {"query": "persisted snapshot", "max_tokens": 500}
    });
    let first = handler.handle_request("tools/call", &build_call).unwrap();
    assert_eq!(first["isError"], false);
    assert_eq!(search_tree_walk_count(&memory_root), 1);
    drop(handler);

    let mut restarted = ShortMcpHandler::new(&server.addr, &memory_root).unwrap();
    let second = restarted.handle_request("tools/call", &build_call).unwrap();
    assert_eq!(second["isError"], false);
    let second_text = second["content"][0]["text"].as_str().unwrap();
    let second_parsed: Value = serde_json::from_str(second_text).unwrap();
    assert_eq!(second_parsed["cache_status"], "hit");
    assert_eq!(search_tree_walk_count(&memory_root), 1);

    unregister_search_tree_walk_root(&memory_root);
    std::fs::remove_dir_all(&memory_root).ok();
}
#[test]
fn context_build_rebuilds_after_visible_persistent_mutation() {
    let (mut handler, _server, memory_root) = temp_handler();
    register_search_tree_walk_root(&memory_root);
    let store = MemoryStore::open(&memory_root).unwrap();
    let first_record = MemoryRecord::new(
        "blockchain/security/audit/FIRST".to_string(),
        "agent:test".to_string(),
        "FIRST RECORD".to_string(),
        vec!["recovery".to_string()],
        "ORIGINAL SEARCH CONTENT".to_string(),
    );
    store
        .write_record_atomic(Path::new("blockchain/security/audit/FIRST"), &first_record)
        .unwrap();
    let build_call = json!({
        "name": "short_context_build",
        "arguments": {"query": "search content", "max_tokens": 500}
    });
    let first = handler.handle_request("tools/call", &build_call).unwrap();
    assert_eq!(first["isError"], false);
    assert_eq!(search_tree_walk_count(&memory_root), 1);

    let second_record = MemoryRecord::new(
        "blockchain/security/audit/SECOND".to_string(),
        "agent:test".to_string(),
        "SECOND RECORD".to_string(),
        vec!["recovery".to_string()],
        "NEW SEARCH CONTENT".to_string(),
    );
    store
        .write_record_atomic(
            Path::new("blockchain/security/audit/SECOND"),
            &second_record,
        )
        .unwrap();
    let second = handler.handle_request("tools/call", &build_call).unwrap();
    assert_eq!(second["isError"], false);
    let second_text = second["content"][0]["text"].as_str().unwrap();
    let second_parsed: Value = serde_json::from_str(second_text).unwrap();
    assert_eq!(second_parsed["cache_status"], "miss");
    assert_eq!(search_tree_walk_count(&memory_root), 2);

    unregister_search_tree_walk_root(&memory_root);
    std::fs::remove_dir_all(&memory_root).ok();
}
#[test]
fn invalidate_removes_matching_cache_entries() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let put_call = json!({
        "name": "short_context_put",
        "arguments": {"cache_key": "toinvalidate", "content": "c", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &put_call).unwrap();

    let invalidate_call = json!({
        "name": "short_invalidate",
        "arguments": {"pattern": "MMU:V1:PACK:toinvalidate"}
    });
    let result = handler
        .handle_request("tools/call", &invalidate_call)
        .unwrap();
    assert_eq!(result["isError"], false);

    let get_call = json!({"name": "short_context_get", "arguments": {"cache_key": "toinvalidate"}});
    let get_result = handler.handle_request("tools/call", &get_call).unwrap();
    assert_eq!(get_result["isError"], true);
}
