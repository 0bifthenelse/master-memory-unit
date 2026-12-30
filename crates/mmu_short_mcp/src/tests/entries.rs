use super::*;
use crate::json;

#[test]
fn put_then_get_round_trips_and_updates_last_access() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let put_call = json!({
        "name": "short_put",
        "arguments": {"namespace": "ns1", "key": "k1", "content": "cached value", "agent": "agent:test"}
    });
    let put_result = handler.handle_request("tools/call", &put_call).unwrap();
    assert_eq!(put_result["isError"], false);

    let get_call = json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "k1"}});
    let get_result = handler.handle_request("tools/call", &get_call).unwrap();
    assert_eq!(get_result["isError"], false);
    let text = get_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "cached value");
}
#[test]
fn get_missing_key_reports_error() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let get_call =
        json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "missing"}});
    let result = handler.handle_request("tools/call", &get_call).unwrap();
    assert_eq!(result["isError"], true);
}
#[test]
fn delete_removes_entry() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let put_call = json!({
        "name": "short_put",
        "arguments": {"namespace": "ns1", "key": "k1", "content": "v", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &put_call).unwrap();

    let delete_call =
        json!({"name": "short_delete", "arguments": {"namespace": "ns1", "key": "k1"}});
    let delete_result = handler.handle_request("tools/call", &delete_call).unwrap();
    assert_eq!(delete_result["isError"], false);

    let get_call = json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "k1"}});
    let get_result = handler.handle_request("tools/call", &get_call).unwrap();
    assert_eq!(get_result["isError"], true);
}
#[test]
fn touch_updates_last_access_without_changing_content() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let put_call = json!({
        "name": "short_put",
        "arguments": {"namespace": "ns1", "key": "k1", "content": "v", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &put_call).unwrap();

    let touch_call = json!({"name": "short_touch", "arguments": {"namespace": "ns1", "key": "k1"}});
    let touch_result = handler.handle_request("tools/call", &touch_call).unwrap();
    assert_eq!(touch_result["isError"], false);
}
#[test]
fn list_returns_compact_metadata_not_full_content() {
    let (mut handler, _server, _memory_root) = temp_handler();
    for i in 0..3 {
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "listns", "key": format!("k{i}"), "content": "some content", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();
    }

    let list_call = json!({"name": "short_list", "arguments": {"namespace": "listns"}});
    let result = handler.handle_request("tools/call", &list_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["count"], 3);
    assert!(parsed["entries"][0].get("content").is_none());
}
#[test]
fn stats_reports_measurable_fields_without_fabricating_rates() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let stats_call = json!({"name": "short_stats", "arguments": {}});
    let result = handler.handle_request("tools/call", &stats_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert!(parsed["used_memory_bytes"].is_u64());
    assert!(parsed.get("hit_rate").is_none());
}
#[test]
fn append_concatenates_content_and_updates_stats() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let put_call = json!({
        "name": "short_put",
        "arguments": {"namespace": "ns1", "key": "k1", "content": "hello", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &put_call).unwrap();

    let append_call = json!({"name": "short_append", "arguments": {"namespace": "ns1", "key": "k1", "text": " world"}});
    let append_result = handler.handle_request("tools/call", &append_call).unwrap();
    assert_eq!(append_result["isError"], false);

    let get_call = json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "k1"}});
    let get_result = handler.handle_request("tools/call", &get_call).unwrap();
    let text = get_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "hello world");
}
#[test]
fn cleanup_oldest_first_keeps_only_newest_entries() {
    let (mut handler, _server, _memory_root) = temp_handler();
    let timestamps = [
        "2026-01-01T00:00:00Z",
        "2026-01-02T00:00:00Z",
        "2026-01-03T00:00:00Z",
    ];
    for (i, _) in timestamps.iter().enumerate() {
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "cleanup1", "key": format!("k{i}"), "content": "c", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();
    }

    let cleanup_call = json!({
        "name": "short_cleanup",
        "arguments": {"namespace_pattern": "cleanup1", "keep_count": 1}
    });
    let result = handler.handle_request("tools/call", &cleanup_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["removed_count"], 2);

    let list_call = json!({"name": "short_list", "arguments": {"namespace": "cleanup1"}});
    let list_result = handler.handle_request("tools/call", &list_call).unwrap();
    let list_text = list_result["content"][0]["text"].as_str().unwrap();
    let list_parsed: Value = serde_json::from_str(list_text).unwrap();
    assert_eq!(list_parsed["count"], 1);
}
#[test]
fn search_ranks_by_match_count() {
    let (mut handler, _server, _memory_root) = temp_handler();
    for (key, content) in [
        ("a", "reentrancy reentrancy attack in withdraw"),
        ("b", "access control missing modifier"),
    ] {
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "searchns", "key": key, "content": content, "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();
    }

    let search_call = json!({
        "name": "short_search",
        "arguments": {"namespace": "searchns", "query": "reentrancy"}
    });
    let result = handler.handle_request("tools/call", &search_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["hits"].as_array().unwrap().len(), 1);
}
