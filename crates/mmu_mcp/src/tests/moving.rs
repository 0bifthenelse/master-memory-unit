//! Move, delete, restore and purge tests.
use super::temp_handler;
use serde_json::{json, Value};

#[test]
fn delete_then_restore_round_trips_through_tool_calls() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "KEEP ME", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/RECORD"}});
    let delete_result = handler.handle_request("tools/call", &delete_call).unwrap();
    assert_eq!(delete_result["isError"], false);

    let read_missing = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
    let missing_result = handler.handle_request("tools/call", &read_missing).unwrap();
    assert_eq!(missing_result["isError"], true);

    let read_trashed = json!({"name": "memory_read", "arguments": {"path": "trash/a/RECORD"}});
    let trashed_result = handler.handle_request("tools/call", &read_trashed).unwrap();
    assert_eq!(trashed_result["isError"], false);

    let restore_call = json!({"name": "memory_restore", "arguments": {"path": "a/RECORD"}});
    let restore_result = handler.handle_request("tools/call", &restore_call).unwrap();
    assert_eq!(restore_result["isError"], false);

    let read_restored = handler.handle_request("tools/call", &read_missing).unwrap();
    assert_eq!(read_restored["isError"], false);
    let text = read_restored["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["content"], "KEEP ME");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn move_relocates_record_to_new_path() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/OLD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let move_call = json!({
        "name": "memory_move",
        "arguments": {"from_path": "a/OLD", "to_path": "b/NEW"}
    });
    let move_result = handler.handle_request("tools/call", &move_call).unwrap();
    assert_eq!(move_result["isError"], false);

    let read_old = json!({"name": "memory_read", "arguments": {"path": "a/OLD"}});
    assert_eq!(
        handler.handle_request("tools/call", &read_old).unwrap()["isError"],
        true
    );
    let read_new = json!({"name": "memory_read", "arguments": {"path": "b/NEW"}});
    assert_eq!(
        handler.handle_request("tools/call", &read_new).unwrap()["isError"],
        false
    );
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn move_produces_a_journal_entry() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/OLD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let move_call = json!({
        "name": "memory_move",
        "arguments": {"from_path": "a/OLD", "to_path": "b/NEW"}
    });
    handler.handle_request("tools/call", &move_call).unwrap();

    let history_call = json!({"name": "memory_history", "arguments": {"path": "a/OLD"}});
    let result = handler.handle_request("tools/call", &history_call).unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    let entries = parsed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["operation"], "MOVE");
    assert_eq!(entries[0]["result"], "OK");
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn delete_missing_record_reports_error() {
    let (mut handler, dir) = temp_handler();
    let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/NOPE"}});
    let result = handler.handle_request("tools/call", &delete_call).unwrap();
    assert_eq!(result["isError"], true);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn purge_without_confirm_is_rejected_and_record_survives() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();
    let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/RECORD"}});
    handler.handle_request("tools/call", &delete_call).unwrap();

    let purge_call = json!({
        "name": "memory_purge",
        "arguments": {"trashed_path": "trash/a/RECORD", "confirm": false}
    });
    let result = handler.handle_request("tools/call", &purge_call).unwrap();
    assert_eq!(result["isError"], true);

    let read_trashed = json!({"name": "memory_read", "arguments": {"path": "trash/a/RECORD"}});
    assert_eq!(
        handler.handle_request("tools/call", &read_trashed).unwrap()["isError"],
        false
    );
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn purge_of_non_trash_path_is_rejected() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();

    let purge_call = json!({
        "name": "memory_purge",
        "arguments": {"trashed_path": "a/RECORD", "confirm": true}
    });
    let result = handler.handle_request("tools/call", &purge_call).unwrap();
    assert_eq!(result["isError"], true);
    std::fs::remove_dir_all(&dir).ok();
}
#[test]
fn purge_with_confirm_permanently_removes_trashed_record() {
    let (mut handler, dir) = temp_handler();
    let write_call = json!({
        "name": "memory_write",
        "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &write_call).unwrap();
    let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/RECORD"}});
    handler.handle_request("tools/call", &delete_call).unwrap();

    let purge_call = json!({
        "name": "memory_purge",
        "arguments": {"trashed_path": "trash/a/RECORD", "confirm": true}
    });
    let result = handler.handle_request("tools/call", &purge_call).unwrap();
    assert_eq!(result["isError"], false);

    let read_trashed = json!({"name": "memory_read", "arguments": {"path": "trash/a/RECORD"}});
    assert_eq!(
        handler.handle_request("tools/call", &read_trashed).unwrap()["isError"],
        true
    );
    std::fs::remove_dir_all(&dir).ok();
}
