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
