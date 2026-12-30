//! Read, initialize, stats and history tests.
use super::{call_payload, temp_handler};
use crate::last_read::LastReadTracker;
use serde_json::{json, Value};
use std::path::Path;

#[test]
fn write_then_read_round_trips_through_tool_calls() {
    let (mut handler, dir) = temp_handler();

    let write_call = json!({
        "name": "memory_write",
        "arguments": {
            "path": "blockchain/security/audit/REENTRANCY",
            "summary": "REENTRANCY AUDIT NOTES",
            "tags": ["security"],
            "content": "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE",
            "agent": "agent:test"
        }
    });
    let write_result = handler.handle_request("tools/call", &write_call).unwrap();
    assert_eq!(write_result["isError"], false);

    let read_call = json!({
        "name": "memory_read",
        "arguments": {"path": "blockchain/security/audit/REENTRANCY"}
    });
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    assert_eq!(read_result["isError"], false);
    let text = read_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["revision"], 1);
    assert!(parsed["content"]
        .as_str()
        .unwrap()
        .contains("ATTACKER RE-ENTERS"));

    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn memory_read_uppercases_tags_without_mutating_storage() {
    let (mut handler, dir) = temp_handler();
    let path = "a/RECORD";
    let write_call = json!({
        "name": "memory_write",
        "arguments": {
            "path": path,
            "summary": "S",
            "tags": ["todo_item"],
            "content": "C",
            "agent": "agent:test"
        }
    });
    let write_result = handler.handle_request("tools/call", &write_call).unwrap();
    assert_eq!(write_result["isError"], false);

    let read_call = json!({
        "name": "memory_read",
        "arguments": {
            "path": path,
            "metadata_only": true
        }
    });
    let read_result = handler.handle_request("tools/call", &read_call).unwrap();
    assert_eq!(read_result["isError"], false);
    let text = read_result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["tags"], json!(["TODO_ITEM"]));

    let stored = handler.store.read_record(Path::new(path)).unwrap();
    assert_eq!(stored.tags, vec!["todo_item".to_string()]);

    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn answers_leave_out_fields_without_news() {
    let (mut handler, dir) = temp_handler();
    call_payload(
        &mut handler,
        "memory_write",
        json!({"path": "a/RECORD", "summary": "S", "content": "abcdefgh", "agent": "agent:test"}),
    );
    let mut read = |more: Value| {
        let mut arguments = json!({"path": "a/RECORD"});
        for (key, value) in more.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        call_payload(&mut handler, "memory_read", arguments)
    };

    let full = read(json!({}));
    assert_eq!(full["content"], "abcdefgh");
    for absent in ["truncated", "next_cursor", "content_sha256"] {
        assert!(full.get(absent).is_none(), "{absent}");
    }

    let first = read(json!({"max_tokens": 1}));
    assert_eq!(first["content"], "abcd");
    assert_eq!(first["truncated"], true);
    let rest = read(json!({"cursor": first["next_cursor"]}));
    assert_eq!(rest["content"], "efgh");
    assert!(rest.get("truncated").is_none());

    let metadata = read(json!({"metadata_only": true}));
    assert_eq!(metadata["content_sha256"].as_str().unwrap().len(), 64);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn only_content_read_persists_last_read_without_revision_bump() {
    let (mut handler, dir) = temp_handler();
    let path = "a/RECORD";
    let write_call = json!({
        "name": "memory_write",
        "arguments": {
            "path": path,
            "summary": "S",
            "content": "C",
            "agent": "agent:test"
        }
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    for mode in [
        json!({"metadata_only": true}),
        json!({"summary_only": true}),
    ] {
        let mut arguments = mode.as_object().cloned().unwrap();
        arguments.insert("path".to_string(), json!(path));
        let read_call = json!({
            "name": "memory_read",
            "arguments": arguments,
        });
        let result = handler.handle_request("tools/call", &read_call).unwrap();
        assert_eq!(result["isError"], false);
        let stored = handler.store.read_record(Path::new(path)).unwrap();
        assert!(stored.last_read.is_none());
        assert_eq!(stored.revision, 1);
    }

    let content_call = json!({"name": "memory_read", "arguments": {"path": path}});
    let result = handler.handle_request("tools/call", &content_call).unwrap();
    assert_eq!(result["isError"], false);

    let stored = handler.store.read_record(Path::new(path)).unwrap();
    assert!(stored.last_read.is_some());
    assert_eq!(stored.last_read_by, "agent:mcp");
    assert_eq!(stored.revision, 1);

    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn successful_read_updates_exposed_last_read_and_other_operations_do_not() {
    let (mut handler, dir) = temp_handler();
    let write = |id, path: &str| {
        json!({
            "name": "memory_write",
            "arguments": {
                "path": path,
                "summary": format!("RECORD {id}"),
                "content": format!("CONTENT {id}"),
                "agent": "agent:test"
            }
        })
    };
    handler
        .handle_request("tools/call", &write(1, "a/FIRST"))
        .unwrap();
    handler
        .handle_request("tools/call", &write(2, "b/SECOND"))
        .unwrap();
    handler
        .handle_request(
            "tools/call",
            &json!({"name": "memory_read", "arguments": {"path": "a/FIRST"}}),
        )
        .unwrap();

    let first = handler.tool_memory_initialize().unwrap()["last_read"].clone();
    assert_eq!(first["path"], "a/FIRST");
    assert!(first["timestamp"].as_str().is_some());
    assert_eq!(first["source"], "agent:mcp");

    let failed = handler
        .handle_request(
            "tools/call",
            &json!({"name": "memory_read", "arguments": {"path": "missing/RECORD"}}),
        )
        .unwrap();
    assert_eq!(failed["isError"], true);
    handler
        .handle_request("tools/call", &write(3, "c/THIRD"))
        .unwrap();
    handler
        .handle_request(
            "tools/call",
            &json!({"name": "memory_search", "arguments": {"query": "CONTENT"}}),
        )
        .unwrap();
    assert_eq!(
        handler.tool_memory_initialize().unwrap()["last_read"],
        first
    );

    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn newer_read_sequence_cannot_be_regressed_by_older_completion() {
    let mut tracker = LastReadTracker::default();
    let older = tracker.begin_request();
    let newer = tracker.begin_request();
    tracker.complete(newer, "new/RECORD", "2026-07-28T18:00:01Z");
    tracker.complete(older, "old/RECORD", "2026-07-28T18:00:00Z");
    assert_eq!(tracker.as_json()["path"], "new/RECORD");
    assert_eq!(tracker.as_json()["request_sequence"], newer);
}
#[test]
fn stats_reflects_a_fresh_write() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "TWELVE CHARS", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let stats_call = json!({"name": "memory_stats", "arguments": {}});
    let result = handler.handle_request("tools/call", &stats_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["recursive_memory_count"], 1);
    assert_eq!(parsed["recursive_bytes"], "TWELVE CHARS".len());
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn history_returns_empty_entries_not_fabricated_data() {
    let (mut handler, dir) = temp_handler();
    let history_call = json!({"name": "memory_history", "arguments": {"path": "a/RECORD"}});
    let result = handler.handle_request("tools/call", &history_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["entries"].as_array().unwrap().len(), 0);
    std::fs::remove_dir_all(&dir).ok();
}
fn store_entries(root: &Path) -> Vec<(String, bool, u64, std::time::SystemTime)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, bool, u64, std::time::SystemTime)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let metadata = entry.metadata().unwrap();
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .to_string();
            let is_dir = metadata.is_dir();
            out.push((
                relative,
                is_dir,
                if is_dir { 0 } else { metadata.len() },
                metadata.modified().unwrap(),
            ));
            if is_dir {
                walk(&path, root, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn read_only_tools_leave_files_unchanged_and_create_no_unit_directory() {
    let (mut handler, dir) = temp_handler();
    call_payload(
        &mut handler,
        "memory_write",
        json!({"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}),
    );
    // The first use of the search index saves it.
    call_payload(&mut handler, "memory_search", json!({"query": "S"}));
    let before = store_entries(&dir);
    for (name, arguments) in [
        ("memory_list", json!({"namespace": ""})),
        ("memory_get_index", json!({"namespace": "a"})),
        ("memory_stats", json!({})),
        (
            "memory_read",
            json!({"path": "a/RECORD", "metadata_only": true}),
        ),
    ] {
        let result = handler
            .handle_request("tools/call", &json!({"name": name, "arguments": arguments}))
            .unwrap();
        assert_eq!(result["isError"], false, "{name}: {result}");
    }
    assert_eq!(store_entries(&dir), before);
    assert!(!dir.join("unit").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn history_reflects_a_real_update_via_the_journal() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "V1", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let update_call = json!({
        "name": "memory_update",
        "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "V2", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &update_call).unwrap();

    let history_call = json!({"name": "memory_history", "arguments": {"path": "a/RECORD"}});
    let result = handler.handle_request("tools/call", &history_call).unwrap();
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    let entries = parsed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["operation"], "WRITE");
    assert_eq!(entries[0]["new_revision"], 2);
    assert_eq!(entries[0]["result"], "OK");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn several_records_in_one_read() {
    let (mut handler, dir) = temp_handler();
    for path in ["a/ONE", "a/TWO"] {
        call_payload(
            &mut handler,
            "memory_write",
            json!({"path": path, "summary": "S", "content": "abcdefgh", "agent": "agent:test"}),
        );
    }
    let paths = json!(["a/one", "a/GONE", "a/TWO", "a/ONE"]);
    let answer = call_payload(&mut handler, "memory_read", json!({"paths": paths}));
    let records = answer["records"].as_array().unwrap();
    let found: Vec<(&Value, &Value)> = records
        .iter()
        .map(|r| (&r["path"], &r["content"]))
        .collect();
    let text = json!("abcdefgh");
    assert_eq!(found, [(&json!("a/ONE"), &text), (&json!("a/TWO"), &text)]);
    let failed = json!([{"path": "a/GONE", "error": "record not found: a/GONE"}]);
    assert_eq!(answer["failed"], failed);

    let arguments = json!({"paths": ["a/ONE", "a/TWO"], "max_tokens": 1});
    let cut = call_payload(&mut handler, "memory_read", arguments);
    let rows = cut["records"].as_array().unwrap();
    let cuts: Vec<Value> = rows
        .iter()
        .map(|r| json!([r["content"], r["next_cursor"], r["truncated"]]))
        .collect();
    assert_eq!(cuts, [json!(["abcd", 4, true]), json!(["", 0, true])]);
    assert!(cut.get("failed").is_none());

    for (arguments, expected) in [
        (json!({}), "give path, or paths"),
        (json!({"paths": []}), "give path, or paths"),
        (json!({"paths": ["a/ONE", 1]}), "give path, or paths"),
        (json!({"paths": vec!["a/ONE"; 21]}), "give path, or paths"),
        (
            json!({"path": "a/ONE", "paths": ["a/TWO"]}),
            "give path, or paths",
        ),
        (json!({"paths": ["a/ONE"], "cursor": 4}), "need path"),
    ] {
        let call = json!({"name": "memory_read", "arguments": arguments});
        let result = handler.handle_request("tools/call", &call).unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["isError"], true, "{call}");
        assert!(
            text.starts_with("INVALID_READ: ") && text.contains(expected),
            "{text}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}
