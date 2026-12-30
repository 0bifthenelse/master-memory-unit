//! Activity event mapping tests.
use crate::activity_events::{activity_for_start, activity_for_success};
use mmu_core::ActivityEventType;
use serde_json::json;

// ── activity_for_success tests ──────────────────────────────────

#[test]
fn activity_read_emits_path() {
    let events = activity_for_success(
        "memory_read",
        &json!({}),
        &json!({"path": "alpha/beta/RECORD"}),
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, ActivityEventType::Read);
    assert_eq!(events[0].1, "alpha/beta/RECORD");
}

#[test]
fn activity_search_emits_one_event_for_the_successful_instruction() {
    let events = activity_for_success(
        "memory_search",
        &json!({}),
        &json!({"hits": [
            {"path": "a/ONE"},
            {"path": "b/TWO"}
        ]}),
    );
    assert_eq!(
        events,
        vec![(ActivityEventType::Search, "a/ONE".to_string())]
    );
}

#[test]
fn activity_context_pack_emits_recall_per_chunk() {
    let events = activity_for_success(
        "memory_context_pack",
        &json!({}),
        &json!({
            "chunks": [{"path": "a/ONE"}, {"path": "b/TWO"}]
        }),
    );
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|(t, _)| *t == ActivityEventType::Recall));
}

#[test]
fn activity_write_and_append_emit_write() {
    for name in &["memory_write", "memory_append"] {
        let events = activity_for_success(name, &json!({}), &json!({"path": "demo/REC"}));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Write);
        assert_eq!(events[0].1, "demo/REC");
    }
}

#[test]
fn activity_update_emits_update() {
    let events = activity_for_success("memory_update", &json!({}), &json!({"path": "demo/REC"}));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, ActivityEventType::Update);
}

#[test]
fn activity_move_emits_delete_then_write() {
    let events = activity_for_success(
        "memory_move",
        &json!({"from_path": "a/ONE", "to_path": "b/TWO"}),
        &json!({"action": "moved"}),
    );
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], (ActivityEventType::Delete, "a/ONE".to_string()));
    assert_eq!(events[1], (ActivityEventType::Write, "b/TWO".to_string()));
}

#[test]
fn activity_delete_emits_delete() {
    let events = activity_for_success("memory_delete", &json!({}), &json!({"path": "gone/REC"}));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, ActivityEventType::Delete);
    assert_eq!(events[0].1, "gone/REC");
}

#[test]
fn activity_purge_strips_trash_prefix() {
    let events = activity_for_success(
        "memory_purge",
        &json!({"trashed_path": "trash/demo/REC"}),
        &json!({"action": "purged"}),
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, ActivityEventType::Delete);
    assert_eq!(events[0].1, "demo/REC");
}

#[test]
fn activity_list_and_stats_emit_recall_namespace() {
    for name in &[
        "memory_list",
        "memory_validate",
        "memory_stats",
        "memory_get_index",
        "memory_reindex",
    ] {
        let events = activity_for_success(
            name,
            &json!({"namespace": "blockchain/security"}),
            &json!({}),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Recall);
        assert_eq!(events[0].1, "blockchain/security");
    }
}

#[test]
fn activity_initialize_and_leak_audit_emit_nothing() {
    for name in &["memory_initialize", "memory_leak_audit"] {
        let events = activity_for_success(name, &json!({}), &json!({}));
        assert!(events.is_empty(), "{name} should emit no activity");
    }
}

#[test]
fn activity_unknown_tool_emits_nothing() {
    let events = activity_for_success("unknown_tool", &json!({}), &json!({}));
    assert!(events.is_empty());
}

#[test]
fn activity_history_emits_recall() {
    let events = activity_for_success(
        "memory_history",
        &json!({}),
        &json!({"path": "samples/tui/ORIENTATION"}),
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, ActivityEventType::Recall);
    assert_eq!(events[0].1, "samples/tui/ORIENTATION");
}

#[test]
fn activity_restore_emits_write() {
    let events = activity_for_success(
        "memory_restore",
        &json!({}),
        &json!({"path": "restored/REC"}),
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, ActivityEventType::Write);
}

#[test]
fn activity_empty_search_still_emits_search_activity() {
    let events = activity_for_success("memory_search", &json!({}), &json!({"hits": []}));
    assert_eq!(events, vec![(ActivityEventType::Search, String::new())]);
}

// ── activity_for_start tests ────────────────────────────────────

#[test]
fn activity_start_read_emits_path_from_args() {
    let events = activity_for_start("memory_read", &json!({"path": "alpha/beta/RECORD"}));
    assert_eq!(
        events,
        vec![(ActivityEventType::Read, "alpha/beta/RECORD".to_string())]
    );
}

#[test]
fn activity_start_write_and_append_emit_write_from_args() {
    for name in &["memory_write", "memory_append"] {
        let events = activity_for_start(name, &json!({"path": "demo/REC"}));
        assert_eq!(
            events,
            vec![(ActivityEventType::Write, "demo/REC".to_string())]
        );
    }
}

#[test]
fn activity_start_update_emits_update_from_args() {
    let events = activity_for_start("memory_update", &json!({"path": "demo/REC"}));
    assert_eq!(
        events,
        vec![(ActivityEventType::Update, "demo/REC".to_string())]
    );
}

#[test]
fn activity_start_delete_emits_delete_from_args() {
    let events = activity_for_start("memory_delete", &json!({"path": "gone/REC"}));
    assert_eq!(
        events,
        vec![(ActivityEventType::Delete, "gone/REC".to_string())]
    );
}

#[test]
fn activity_start_restore_emits_write_from_args() {
    let events = activity_for_start("memory_restore", &json!({"path": "restored/REC"}));
    assert_eq!(
        events,
        vec![(ActivityEventType::Write, "restored/REC".to_string())]
    );
}

#[test]
fn activity_start_purge_strips_trash_prefix_from_args() {
    let events = activity_for_start("memory_purge", &json!({"trashed_path": "trash/demo/REC"}));
    assert_eq!(
        events,
        vec![(ActivityEventType::Delete, "demo/REC".to_string())]
    );
}

#[test]
fn activity_start_move_emits_delete_then_write_from_args() {
    let events = activity_for_start(
        "memory_move",
        &json!({"from_path": "a/ONE", "to_path": "b/TWO"}),
    );
    assert_eq!(
        events,
        vec![
            (ActivityEventType::Delete, "a/ONE".to_string()),
            (ActivityEventType::Write, "b/TWO".to_string()),
        ]
    );
}

#[test]
fn activity_start_unscoped_tools_emit_nothing() {
    for name in &[
        "memory_search",
        "memory_context_pack",
        "memory_list",
        "memory_get_index",
        "memory_validate",
        "memory_reindex",
        "memory_stats",
        "memory_history",
        "memory_initialize",
        "memory_leak_audit",
        "unknown_tool",
    ] {
        let events = activity_for_start(name, &json!({}));
        assert!(
            events.is_empty(),
            "{name} should not start a lifecycle scope"
        );
    }
}
