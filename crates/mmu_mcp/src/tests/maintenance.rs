//! Maintenance tool tests: prune, validate, reindex and leak audit.
use super::{call_payload, temp_handler};
use crate::McpHandler;
use mmu_core::regenerate_index;
use serde_json::{json, Value};
use std::path::Path;

#[test]
fn prune_empty_removes_only_confirmed_index_only_namespaces() {
    let (mut handler, dir) = temp_handler();
    let active_write = json!({
        "name": "memory_write",
        "arguments": {
            "path": "active/RECORD",
            "summary": "ACTIVE",
            "content": "KEEP",
            "agent": "agent:test"
        }
    });
    handler.handle_request("tools/call", &active_write).unwrap();

    std::fs::create_dir_all(dir.join("empty/nested")).unwrap();
    std::fs::create_dir_all(dir.join("hidden")).unwrap();
    std::fs::write(dir.join("hidden/.keep"), "keep").unwrap();
    std::fs::create_dir_all(dir.join("linked")).unwrap();
    std::os::unix::fs::symlink(dir.join("active"), dir.join("linked/active_link")).unwrap();
    std::fs::create_dir_all(dir.join("trash/empty")).unwrap();
    regenerate_index(&handler.store, Path::new("")).unwrap();

    let unconfirmed = handler
        .handle_request(
            "tools/call",
            &json!({
                "name": "memory_prune_empty",
                "arguments": {"namespace": "", "confirm": false}
            }),
        )
        .unwrap();
    assert_eq!(unconfirmed["isError"], true);
    assert!(dir.join("empty/nested").is_dir());

    let confirmed = handler
        .handle_request(
            "tools/call",
            &json!({
                "name": "memory_prune_empty",
                "arguments": {"namespace": "", "confirm": true}
            }),
        )
        .unwrap();
    assert_eq!(confirmed["isError"], false);
    let payload: Value =
        serde_json::from_str(confirmed["content"][0]["text"].as_str().unwrap()).unwrap();
    let pruned: Vec<&str> = payload["pruned_namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|path| path.as_str().unwrap())
        .collect();
    assert_eq!(pruned, vec!["empty", "empty/nested"]);
    assert!(!dir.join("empty").exists());
    assert!(dir.join("active/RECORD").is_file());
    assert!(dir.join("hidden/.keep").is_file());
    assert!(dir.join("linked/active_link").is_symlink());
    assert!(dir.join("trash/empty").is_dir());
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn validate_reports_no_violations_for_clean_namespace() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let validate_call = json!({"name": "memory_validate", "arguments": {"namespace": "a"}});
    let result = handler
        .handle_request("tools/call", &validate_call)
        .unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["valid"], true);
    assert_eq!(parsed["violations"].as_array().unwrap().len(), 0);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn validate_detects_a_malformed_record_file() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    std::fs::write(dir.join("a").join("BROKEN"), "not a valid record").unwrap();

    let validate_call = json!({"name": "memory_validate", "arguments": {"namespace": "a"}});
    let result = handler
        .handle_request("tools/call", &validate_call)
        .unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["valid"], false);
    assert!(!parsed["violations"].as_array().unwrap().is_empty());
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn reindex_rebuilds_stale_aggregates_and_search_snapshot() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "NEEDLE CONTENT HERE", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let reindex_call = json!({"name": "memory_reindex", "arguments": {"namespace": ""}});
    let result = handler.handle_request("tools/call", &reindex_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["indexed_paths"], 1);
    let mut restarted = McpHandler::new(&dir).unwrap();
    let found = call_payload(&mut restarted, "memory_search", json!({"query": "needle"}));
    assert_eq!(found["index_source"], "persisted");
    assert_eq!(found["index_generation"], parsed["generation"]);
    assert_eq!(found["hits"][0]["path"], "a/RECORD");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn leak_audit_detects_a_marker_file_outside_confinement_root_and_ignores_files_inside() {
    let (mut handler, dir) = temp_handler();

    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let outside_dir = std::env::temp_dir().join(format!(
        "mmu_mcp_leak_test_outside_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("LEAKED"), "LAST_READ=NEVER\nTYPE=MEMORY\n").unwrap();

    let audit_call = json!({
        "name": "memory_leak_audit",
        "arguments": {"scan_dirs": [outside_dir.to_string_lossy()]}
    });
    let result = handler.handle_request("tools/call", &audit_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["leak_count"], 1);

    std::fs::remove_dir_all(&outside_dir).ok();
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn reindex_recovers_stale_abandoned_locks() {
    let (mut handler, dir) = temp_handler();
    let locks_dir = dir.join("internal").join("locks");
    std::fs::create_dir_all(&locks_dir).unwrap();
    std::fs::write(locks_dir.join("STALEHASH"), b"").unwrap();
    let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let file = std::fs::File::open(locks_dir.join("STALEHASH")).unwrap();
    file.set_modified(old_time).unwrap();

    let reindex_call = json!({"name": "memory_reindex", "arguments": {"namespace": ""}});
    let result = handler.handle_request("tools/call", &reindex_call).unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["recovered_abandoned_locks"], 1);
    assert!(!locks_dir.join("STALEHASH").exists());
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn validate_at_root_skips_internal_and_unit_directories() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();
    // Trigger a real write into internal/journal and internal/locks.
    let update_call = json!({
        "name": "memory_update",
        "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "C2", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &update_call).unwrap();

    // Simulate a canonical unit/ tree with a non-UTF8 binary, as the
    // real /master/memory/unit/bin does.
    let unit_bin = dir.join("unit").join("bin");
    std::fs::create_dir_all(&unit_bin).unwrap();
    std::fs::write(
        unit_bin.join("MASTER_MEMORY_UNIT"),
        [0xff, 0xfe, 0x00, 0x01],
    )
    .unwrap();

    let validate_call = json!({"name": "memory_validate", "arguments": {"namespace": ""}});
    let result = handler
        .handle_request("tools/call", &validate_call)
        .unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        parsed["valid"], true,
        "violations: {:?}",
        parsed["violations"]
    );
    std::fs::remove_dir_all(&dir).ok();
}
