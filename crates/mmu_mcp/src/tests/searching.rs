//! Search, context-pack and search state tests.
use super::{call_payload, temp_handler};
use crate::McpHandler;
use serde_json::{json, Value};

#[test]
fn search_and_context_pack_exclude_operational_namespaces() {
    let (mut handler, dir) = temp_handler();
    for path in [
        "development/ACTIVE",
        "trash/migration_backup/OLD",
        "internal/fixture/HIDDEN",
    ] {
        let call = json!({
            "name": "memory_write",
            "arguments": {
                "path": path,
                "summary": "UNIQUE OPERATIONAL EXCLUSION NEEDLE",
                "content": "UNIQUE OPERATIONAL EXCLUSION NEEDLE",
                "agent": "agent:test"
            }
        });
        let result = handler.handle_request("tools/call", &call).unwrap();
        assert_eq!(result["isError"], false);
    }

    let search = handler
        .handle_request(
            "tools/call",
            &json!({
                "name": "memory_search",
                "arguments": {"query": "operational exclusion needle"}
            }),
        )
        .unwrap();
    let search_payload: Value =
        serde_json::from_str(search["content"][0]["text"].as_str().unwrap()).unwrap();
    let search_paths: Vec<&str> = search_payload["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["path"].as_str().unwrap())
        .collect();
    assert_eq!(search_paths, vec!["development/ACTIVE"]);

    let pack = handler
        .handle_request(
            "tools/call",
            &json!({
                "name": "memory_context_pack",
                "arguments": {"query": "operational exclusion needle"}
            }),
        )
        .unwrap();
    let pack_payload: Value =
        serde_json::from_str(pack["content"][0]["text"].as_str().unwrap()).unwrap();
    let pack_paths: Vec<&str> = pack_payload["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chunk| chunk["path"].as_str().unwrap())
        .collect();
    assert_eq!(pack_paths, vec!["development/ACTIVE"]);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn search_and_context_pack_tools_work_end_to_end() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {
            "path": "a/NEEDLE",
            "summary": "S",
            "content": "A SEARCHABLE NEEDLE IN THE HAYSTACK",
            "agent": "agent:test"
        }
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let search_call = json!({"name": "memory_search", "arguments": {"query": "NEEDLE"}});
    let search_result = handler.handle_request("tools/call", &search_call).unwrap();
    assert_eq!(search_result["isError"], false);
    let text = search_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["hits"][0]["path"], "a/NEEDLE");

    let pack_call =
        json!({"name": "memory_context_pack", "arguments": {"query": "NEEDLE", "max_tokens": 200}});
    let pack_result = handler.handle_request("tools/call", &pack_call).unwrap();
    assert_eq!(pack_result["isError"], false);
    let pack_text = pack_result["content"][0]["text"].as_str().unwrap();
    let pack_parsed: Value = serde_json::from_str(pack_text).unwrap();
    assert_eq!(pack_parsed["chunks"][0]["path"], "a/NEEDLE");

    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn search_source_goes_from_rebuilt_to_memory_to_persisted() {
    let (mut handler, dir) = temp_handler();
    call_payload(
        &mut handler,
        "memory_write",
        json!({"path":"project/RECORD","summary":"CACHE NEEDLE","content":"CACHE NEEDLE CONTENT","agent":"agent:test"}),
    );
    let first = call_payload(
        &mut handler,
        "memory_search",
        json!({"query":"CACHE NEEDLE"}),
    );
    assert_eq!(first["index_source"], "rebuilt");
    let second = call_payload(
        &mut handler,
        "memory_search",
        json!({"query":"CACHE NEEDLE"}),
    );
    assert_eq!(second["index_source"], "memory");
    let generation = first["index_generation"].clone();
    drop(handler);
    let (mut restarted, _) = (McpHandler::new(&dir).unwrap(), dir.clone());
    let persisted = call_payload(
        &mut restarted,
        "memory_search",
        json!({"query":"CACHE NEEDLE"}),
    );
    assert_eq!(persisted["index_source"], "persisted");
    assert_eq!(persisted["index_generation"], generation);
    call_payload(
        &mut restarted,
        "memory_write",
        json!({"path":"project/SECOND","summary":"SECOND NEEDLE","content":"SECOND CONTENT","agent":"agent:test"}),
    );
    let incremental = call_payload(
        &mut restarted,
        "memory_search",
        json!({"query":"SECOND NEEDLE"}),
    );
    assert_eq!(incremental["index_source"], "memory");
    assert_eq!(incremental["hits"][0]["path"], "project/SECOND");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn failed_revision_update_preserves_generation_and_hits() {
    let (mut handler, dir) = temp_handler();
    call_payload(
        &mut handler,
        "memory_write",
        json!({"path":"project/STABLE","summary":"STABLE NEEDLE","content":"STABLE CONTENT","agent":"agent:test"}),
    );
    let before = call_payload(
        &mut handler,
        "memory_search",
        json!({"query":"STABLE NEEDLE"}),
    );
    let failed = handler.handle_request("tools/call", &json!({
            "name":"memory_update",
            "arguments":{"path":"project/STABLE","expected_revision":99,"summary":"CHANGED","content":"CHANGED","agent":"agent:test"}
        })).unwrap();
    assert_eq!(failed["isError"], true);
    let after = call_payload(
        &mut handler,
        "memory_search",
        json!({"query":"STABLE NEEDLE"}),
    );
    assert_eq!(after["index_generation"], before["index_generation"]);
    assert_eq!(after["hits"], before["hits"]);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn a_write_without_a_search_keeps_the_snapshot_usable_for_other_servers() {
    let (mut handler, dir) = temp_handler();
    call_payload(&mut handler, "memory_search", json!({"query":"anything"}));
    drop(handler);

    let mut writer = McpHandler::new(&dir).unwrap();
    call_payload(
        &mut writer,
        "memory_write",
        json!({"path":"project/SHARED","summary":"S","content":"SHARED NEEDLE","agent":"agent:test"}),
    );
    let mut reader = McpHandler::new(&dir).unwrap();
    let found = call_payload(&mut reader, "memory_search", json!({"query":"needle"}));
    assert_eq!(found["index_source"], "persisted");
    assert_eq!(found["hits"][0]["path"], "project/SHARED");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn changes_include_the_exact_second_and_exclude_the_one_before() {
    let (mut handler, dir) = temp_handler();
    let mut record = mmu_core::MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:test".to_string(),
        "S".to_string(),
        vec![],
        "C".to_string(),
    );
    record.last_write = "2027-01-05T12:00:00Z".to_string();
    handler
        .store
        .write_record_atomic(std::path::Path::new("a/RECORD"), &record)
        .unwrap();
    for (since, expected) in [
        ("2027-01-05T12:00:00Z", 1),
        ("2027-01-05T12:00:01Z", 0),
        ("2027-01-05T14:00:00+02:00", 1),
        ("2027-01-05", 1),
        ("2027-01-06", 0),
    ] {
        let answer = call_payload(&mut handler, "memory_changes", json!({"since": since}));
        assert_eq!(
            answer["changes"].as_array().unwrap().len(),
            expected,
            "{since}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn duplicates_reach_the_threshold_and_not_one_word_less() {
    let (mut handler, dir) = temp_handler();
    // ONE and TWO share 4 of 5 words. ONE and THREE share 3 of 4, just under the threshold.
    for (path, content) in [
        ("a/ONE", "red green blue white"),
        ("a/TWO", "red green blue white black"),
        ("a/THREE", "red green blue"),
        ("b/FOUR", "red green blue white"),
    ] {
        call_payload(
            &mut handler,
            "memory_write",
            json!({"path": path, "summary": "S", "content": content, "agent": "agent:test"}),
        );
    }
    let answer = call_payload(
        &mut handler,
        "memory_duplicates",
        json!({"namespace_filter": "a", "threshold": 0.8}),
    );
    assert_eq!(
        answer["pairs"],
        json!([{"a": "a/ONE", "b": "a/TWO", "similarity": 0.8}])
    );
    std::fs::remove_dir_all(&dir).ok();
}
