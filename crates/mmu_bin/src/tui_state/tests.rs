use super::*;
use mmu_core::record::MemoryRecord;
use std::path::PathBuf;

fn temp_store() -> (MemoryStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_tui_state_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = MemoryStore::open(&dir).unwrap();
    (store, dir)
}

fn seed(store: &MemoryStore, rel: &str, summary: &str, content: &str) {
    let record = MemoryRecord::new(
        rel.to_string(),
        "agent:test".to_string(),
        summary.to_string(),
        Vec::new(),
        content.to_string(),
    );
    store.write_record_atomic(Path::new(rel), &record).unwrap();
}

fn index_of(store: &MemoryStore) -> SearchIndex {
    let policy = mmu_core::PathPolicy::new(store.root());
    SearchIndex::build_from_store_with_policy(store, &policy).unwrap()
}

#[test]
fn open_lists_direct_root_children_only() {
    let (store, dir) = temp_store();
    seed(&store, "blockchain/security/audit/REENTRANCY", "S", "C");
    seed(&store, "a/RECORD", "S2", "C2");

    let state = TuiState::open(&index_of(&store));
    let names: Vec<&str> = state.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["a", "blockchain"]);
    assert!(state.entries.iter().all(|e| e.depth == 0));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn visible_equals_entries_when_no_filter() {
    let (store, dir) = temp_store();
    seed(&store, "a/ONE", "S", "C");
    seed(&store, "b/TWO", "S", "C");

    let state = TuiState::open(&index_of(&store));
    assert_eq!(state.visible.len(), state.entries.len());
    assert_eq!(state.display.len(), state.entries.len());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn navigate_through_visible_matches_entries_by_default() {
    let (store, dir) = temp_store();
    seed(&store, "a/ONE", "S", "C");
    seed(&store, "b/TWO", "S", "C");

    let mut state = TuiState::open(&index_of(&store));
    assert_eq!(state.visible.len(), 2);
    assert_eq!(state.selected, 0);
    state.move_down();
    assert_eq!(state.selected, 1);
    state.move_down();
    assert_eq!(state.selected, 0, "circular: move past end wraps to top");
    state.move_up();
    assert_eq!(
        state.selected, 1,
        "circular: move past start wraps to bottom"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn expanded_paths_returns_collapsed_dirs() {
    let (store, dir) = temp_store();
    seed(&store, "a/ONE", "S", "C");
    seed(&store, "a/b/TWO", "S", "C");

    let mut state = TuiState::open(&index_of(&store));
    assert!(state.expanded_paths().is_empty());

    state.toggle_expand(&index_of(&store));
    let paths = state.expanded_paths();
    assert!(paths.contains("a"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reveal_path_expands_ancestors() {
    let (store, dir) = temp_store();
    seed(&store, "alpha/beta/gamma/REC", "S", "C");

    let mut state = TuiState::open(&index_of(&store));
    assert_eq!(state.entries.len(), 1);
    assert_eq!(state.entries[0].name, "alpha");

    state.reveal_path(&index_of(&store), "alpha/beta/gamma/REC");
    // alpha, beta, gamma, REC should all be visible
    assert!(state.entries.iter().any(|e| e.path == "alpha"));
    assert!(state.entries.iter().any(|e| e.path == "alpha/beta"));
    assert!(state.entries.iter().any(|e| e.path == "alpha/beta/gamma"));
    assert!(state
        .entries
        .iter()
        .any(|e| e.path == "alpha/beta/gamma/REC"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reopen_preserves_expansion() {
    let (store, dir) = temp_store();
    seed(&store, "alpha/beta/REC", "S", "C");

    let mut state = TuiState::open(&index_of(&store));
    state.reveal_path(&index_of(&store), "alpha/beta/REC");
    let expanded = state.expanded_paths();

    let reopened = TuiState::reopen(&index_of(&store), &expanded, None);
    assert!(reopened
        .entries
        .iter()
        .any(|e| e.expanded && e.path == "alpha"));
    assert!(reopened.entries.iter().any(|e| e.path == "alpha/beta"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn toggle_expand_inserts_children_then_collapse_removes_them() {
    let (store, dir) = temp_store();
    seed(&store, "blockchain/security/REENTRANCY", "S", "C");
    seed(&store, "blockchain/perf/GAS", "S", "C");

    let mut state = TuiState::open(&index_of(&store));
    assert_eq!(state.entries.len(), 1);
    assert_eq!(state.entries[0].name, "blockchain");

    state.toggle_expand(&index_of(&store));
    assert_eq!(state.entries.len(), 3);
    assert!(state.entries[0].expanded);
    assert_eq!(state.entries[1].name, "perf");
    assert_eq!(state.entries[1].depth, 1);
    assert_eq!(state.entries[2].name, "security");

    state.toggle_expand(&index_of(&store));
    assert_eq!(state.entries.len(), 1);
    assert!(!state.entries[0].expanded);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reopen_discovers_nested_records_via_filter() {
    let (store, dir) = temp_store();
    seed(
        &store,
        "cli/TUI_CORE_EYE_SYMMETRY",
        "EYE SYMMETRY RECORD",
        "CONTENT",
    );

    // Reopen with a filter matching the leaf record
    let empty = BTreeSet::new();
    let state = TuiState::reopen(&index_of(&store), &empty, Some("eye_symmetry"));

    // The record should be selectable via the filter
    assert!(
        state
            .visible
            .iter()
            .any(|&i| state.entries[i].path == "cli/TUI_CORE_EYE_SYMMETRY"),
        "filter 'eye_symmetry' should discover cli/TUI_CORE_EYE_SYMMETRY"
    );
    // The ancestor 'cli' should be in display for tree connectivity
    assert!(
        state
            .display
            .iter()
            .any(|&i| state.entries[i].path == "cli"),
        "ancestor 'cli' should be in display for tree connectors"
    );

    // Clear the filter: should return to collapsed root-only view
    let state2 = TuiState::reopen(&index_of(&store), &empty, None);
    let names: Vec<&str> = state2.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["cli"]);
    assert!(
        !state2.entries[0].expanded,
        "root 'cli' should remain collapsed without filter"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn delete_selected_trashes_and_removes() {
    let (store, dir) = temp_store();
    seed(&store, "a/ONE", "S", "C");
    seed(&store, "a/TWO", "S", "C");

    let mut state = TuiState::open(&index_of(&store));
    state.toggle_expand(&index_of(&store));
    state.move_down();

    let removed = state.delete_selected(&store);
    assert!(removed);
    let names: Vec<&str> = state.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["a", "TWO"]);
    std::fs::remove_dir_all(&dir).ok();
}
