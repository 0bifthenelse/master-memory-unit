//! Activity event mapping tests.
use crate::activity_events::{activity_for_start, activity_for_success};
use mmu_core::ActivityEventType::{self, Delete, Read, Recall, Search, Update, Write};
use serde_json::{json, Value};

type Events = &'static [(ActivityEventType, &'static str)];

fn owned(events: Events) -> Vec<(ActivityEventType, String)> {
    events
        .iter()
        .map(|(event, path)| (*event, path.to_string()))
        .collect()
}

#[test]
fn a_successful_call_publishes_the_paths_it_touched() {
    let none = json!({});
    let path = json!({"path": "a/ONE"});
    let namespace = json!({"namespace": "a/b"});
    let filter = json!({"namespace_filter": "a/b"});
    let two_paths = json!([{"path": "a/ONE"}, {"path": "b/TWO"}]);
    let hits = json!({"hits": two_paths});
    let records = json!({"records": two_paths});
    let chunks = json!({"chunks": two_paths});
    let no_hits = json!({"hits": []});
    let from_to = json!({"from_path": "a/ONE", "to_path": "b/TWO"});
    let trashed = json!({"trashed_path": "trash/a/ONE"});
    let cases: &[(&str, &Value, &Value, Events)] = &[
        ("memory_read", &none, &path, &[(Read, "a/ONE")]),
        (
            "memory_read",
            &none,
            &records,
            &[(Read, "a/ONE"), (Read, "b/TWO")],
        ),
        ("memory_search", &none, &hits, &[(Search, "a/ONE")]),
        ("memory_search", &none, &no_hits, &[(Search, "")]),
        (
            "memory_context_pack",
            &none,
            &chunks,
            &[(Recall, "a/ONE"), (Recall, "b/TWO")],
        ),
        ("memory_write", &none, &path, &[(Write, "a/ONE")]),
        ("memory_append", &none, &path, &[(Write, "a/ONE")]),
        ("memory_restore", &none, &path, &[(Write, "a/ONE")]),
        ("memory_update", &none, &path, &[(Update, "a/ONE")]),
        ("memory_delete", &none, &path, &[(Delete, "a/ONE")]),
        ("memory_history", &none, &path, &[(Recall, "a/ONE")]),
        (
            "memory_move",
            &from_to,
            &none,
            &[(Delete, "a/ONE"), (Write, "b/TWO")],
        ),
        ("memory_purge", &trashed, &none, &[(Delete, "a/ONE")]),
        ("memory_list", &namespace, &none, &[(Recall, "a/b")]),
        ("memory_validate", &namespace, &none, &[(Recall, "a/b")]),
        ("memory_stats", &namespace, &none, &[(Recall, "a/b")]),
        ("memory_get_index", &namespace, &none, &[(Recall, "a/b")]),
        ("memory_reindex", &namespace, &none, &[(Recall, "a/b")]),
        ("memory_changes", &filter, &none, &[(Recall, "a/b")]),
        ("memory_agenda", &filter, &none, &[(Recall, "a/b")]),
        ("memory_duplicates", &filter, &none, &[(Recall, "a/b")]),
        ("memory_initialize", &none, &none, &[]),
        ("memory_leak_audit", &none, &none, &[]),
        ("unknown_tool", &none, &none, &[]),
    ];
    for (tool, args, payload, expected) in cases {
        assert_eq!(
            activity_for_success(tool, args, payload),
            owned(expected),
            "{tool}"
        );
    }
}

#[test]
fn a_call_with_a_known_path_announces_it_at_the_start() {
    let paths = json!({"paths": ["a/ONE", "b/TWO"]});
    let path = json!({"path": "a/ONE"});
    let from_to = json!({"from_path": "a/ONE", "to_path": "b/TWO"});
    let trashed = json!({"trashed_path": "trash/a/ONE"});
    let cases: &[(&str, &Value, Events)] = &[
        ("memory_read", &path, &[(Read, "a/ONE")]),
        ("memory_read", &paths, &[(Read, "a/ONE"), (Read, "b/TWO")]),
        ("memory_write", &path, &[(Write, "a/ONE")]),
        ("memory_append", &path, &[(Write, "a/ONE")]),
        ("memory_restore", &path, &[(Write, "a/ONE")]),
        ("memory_update", &path, &[(Update, "a/ONE")]),
        ("memory_delete", &path, &[(Delete, "a/ONE")]),
        ("memory_purge", &trashed, &[(Delete, "a/ONE")]),
        (
            "memory_move",
            &from_to,
            &[(Delete, "a/ONE"), (Write, "b/TWO")],
        ),
    ];
    for (tool, args, expected) in cases {
        assert_eq!(activity_for_start(tool, args), owned(expected), "{tool}");
    }
    for tool in [
        "memory_search",
        "memory_context_pack",
        "memory_list",
        "memory_get_index",
        "memory_validate",
        "memory_reindex",
        "memory_stats",
        "memory_history",
        "memory_changes",
        "memory_agenda",
        "memory_duplicates",
        "memory_initialize",
        "memory_leak_audit",
        "unknown_tool",
    ] {
        assert!(activity_for_start(tool, &path).is_empty(), "{tool}");
    }
}
