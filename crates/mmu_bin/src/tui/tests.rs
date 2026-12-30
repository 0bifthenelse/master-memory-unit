use super::*;
use crate::activity::ActivitySource;
use crate::tui::inspector::format_detail;
use crate::tui_state::{TreeEntry, TreeEntryKind};
use mmu_core::persistent::MemoryStore;
use mmu_core::record::MemoryRecord;
use mmu_core::{ActivityEvent, ActivityEventType};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn temp_app() -> (TuiApp, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_tui_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = MemoryStore::open(&dir).unwrap();
    let policy = PathPolicy::new(&dir);
    let app = TuiApp::new(store, policy, TuiConfig::default());
    (app, dir)
}

#[test]
fn format_detail_shows_entry_info() {
    let (app, dir) = temp_app();
    let entry = TreeEntry {
        depth: 0,
        kind: TreeEntryKind::Dir,
        name: "test".to_string(),
        path: "test".to_string(),
        summary: "a test namespace".to_string(),
        expanded: false,
        child_count: 0,
        recursive_record_count: 0,
        content_bytes: 0,
        token_estimate: 0,
        revision: 0,
        last_write: String::new(),
        hash_prefix: String::new(),
    };
    let facts = format_detail(&app.store, &entry, &app.policy, &app.activity);
    assert_eq!(facts.path, "test");
    assert_eq!(facts.kind, "Namespace");
    assert!(facts.entries.is_some() || facts.summary.is_some());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn apply_filter_narrows_entries() {
    let (mut app, dir) = temp_app();
    // Add a memory record to create entries
    let record = MemoryRecord::new(
        "blockchain/test/RECORD".to_string(),
        "agent:test".to_string(),
        "TEST RECORD".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    app.store
        .write_record_atomic(Path::new("blockchain/test/RECORD"), &record)
        .unwrap();
    app.refresh_tree();

    // With recursive filter materialization, filtering can discover
    // nested records whose ancestors also match the filter.
    app.apply_filter("blockchain");
    assert!(
        app.visible_count > 0,
        "filter 'blockchain' should match at least 'blockchain' itself"
    );
    // All visible entries should have 'blockchain' in name, path, or summary
    for &idx in &app.tree.visible {
        if let Some(e) = app.tree.entries.get(idx) {
            let f_lower = "blockchain";
            assert!(
                e.name.to_lowercase().contains(f_lower)
                    || e.path.to_lowercase().contains(f_lower)
                    || e.summary.to_lowercase().contains(f_lower),
                "entry '{}' should match filter 'blockchain'",
                e.path
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn set_notification_expires() {
    let mut app = TuiApp::new(
        MemoryStore::open(std::env::temp_dir().join("mmu_notif_test")).unwrap(),
        PathPolicy::new(&std::env::temp_dir().join("mmu_notif_test")),
        TuiConfig::default(),
    );
    app.set_notification("test message".to_string());
    assert!(app.notification.is_some());
    // Force expiry by backdating the time
    app.notification_time = Instant::now() - std::time::Duration::from_secs(10);
    app.check_notification_expiry();
    assert!(app.notification.is_none());
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("mmu_notif_test"));
}

#[test]
fn topology_dirty_batch_triggers_auto_refresh() {
    let (mut app, dir) = temp_app();

    // Create a record in the store
    let record = MemoryRecord::new(
        "cli/TUI_CORE_EYE_SYMMETRY".to_string(),
        "agent:test".to_string(),
        "TEST".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    app.store
        .write_record_atomic(Path::new("cli/TUI_CORE_EYE_SYMMETRY"), &record)
        .unwrap();

    // Feed a MCP-style Write batch via ingest_activity_batch
    // (simulates what drain_activity_events does)
    let event = ActivityEvent {
        event_type: ActivityEventType::Write,
        path: "cli/TUI_CORE_EYE_SYMMETRY".to_string(),
        namespace: "cli".to_string(),
        timestamp: Instant::now(),
    };
    app.ingest_activity_batch(vec![event], ActivitySource::Mcp, false);

    // The tree should have updated automatically
    assert!(
        app.tree.entries.iter().any(|e| e.path == "cli"),
        "tree should have 'cli' after auto-refresh"
    );

    // An Update-only batch must NOT change membership
    let tree_len_before = app.tree.entries.len();
    let update_event = ActivityEvent {
        event_type: ActivityEventType::Update,
        path: "cli/TUI_CORE_EYE_SYMMETRY".to_string(),
        namespace: "cli".to_string(),
        timestamp: Instant::now(),
    };
    app.ingest_activity_batch(vec![update_event], ActivitySource::Mcp, false);
    assert_eq!(
        app.tree.entries.len(),
        tree_len_before,
        "Update-only batch must not change entries length"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_change_of_the_root_refreshes_the_tree_without_an_activity() {
    let (mut app, dir) = temp_app();
    let record = MemoryRecord::new(
        "cli/NOTE".to_string(),
        "agent:test".to_string(),
        "TEST".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    app.store
        .create_record(Path::new("cli/NOTE"), &record)
        .unwrap();
    app.watcher_reducer = WatcherReducer::new(0);
    let root = app.policy.memory_root().to_path_buf();
    app.watcher_reducer
        .push(crate::watcher::FsEvent::Modified(root));
    assert!(app.drain_watcher_events());
    assert_eq!((app.tree.entries.len(), app.total_memories), (1, 1));
    assert!(app.activity.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}
