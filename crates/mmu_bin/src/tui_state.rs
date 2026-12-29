use mmu_core::index::regenerate_index;
use mmu_core::persistent::MemoryStore;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeEntryKind {
    Dir,
    Memory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub depth: usize,
    pub kind: TreeEntryKind,
    pub name: String,
    pub path: String,
    pub summary: String,
    pub expanded: bool,
    /// Index metadata: child count (direct children for dirs, 0 for memories)
    pub child_count: u64,
    /// Index metadata: recursive record count
    pub recursive_record_count: u64,
    /// Index metadata: content bytes (aggregate for dirs, direct for memories)
    pub content_bytes: u64,
    /// Index metadata: token estimate (aggregate for dirs, direct for memories)
    pub token_estimate: u64,
    /// Index metadata: revision (0 for dirs)
    pub revision: u32,
    /// Index metadata: last write timestamp
    pub last_write: String,
    /// Index metadata: truncated content hash prefix (empty for dirs)
    pub hash_prefix: String,
}

/// Pure, terminal-independent navigation state for the MEMORY_UNIT TUI's
/// namespace tree. Directories are lazily expanded: their children are only
/// loaded (via `regenerate_index`) the moment the operator expands them, so
/// opening the tree never triggers a full recursive scan.
///
/// `entries` is the canonical lazily expanded DFS preorder and always contains
/// every expanded row. `visible` contains the subset of entry indices that
/// match the current filter (all indices when no filter). `display` contains
/// the subset plus any ancestor entries needed for intact tree connectors
/// (auto-computed). `selected_path` tracks selection by path so it survives
/// refresh/filter changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TuiState {
    pub entries: Vec<TreeEntry>,
    /// Indices into `entries` that are selectable (pass filter)
    pub visible: Vec<usize>,
    /// Indices into `entries` that are displayed (visible + ancestor closure)
    pub display: Vec<usize>,
    /// Selection tracked by path so it survives refresh/filter changes.
    /// None when there are no selectable entries.
    pub selected_path: Option<String>,
    /// Legacy numeric selection index into `entries`. Kept during migration;
    /// kept in sync with selected_path automatically.
    pub selected: usize,
}

fn join_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn load_children(store: &MemoryStore, namespace: &str, depth: usize) -> Vec<TreeEntry> {
    let index = match regenerate_index(store, Path::new(namespace)) {
        Ok(index) => index,
        Err(_) => return Vec::new(),
    };
    index
        .entries
        .into_iter()
        .map(|e| TreeEntry {
            depth,
            kind: match e.kind {
                mmu_core::index::EntryKind::Dir => TreeEntryKind::Dir,
                mmu_core::index::EntryKind::Memory => TreeEntryKind::Memory,
            },
            name: e.name.clone(),
            path: join_path(namespace, &e.name),
            summary: e.summary,
            expanded: false,
            child_count: e.child_count,
            recursive_record_count: e.recursive_record_count,
            content_bytes: e.content_bytes,
            token_estimate: e.token_estimate,
            revision: e.revision,
            last_write: e.last_write,
            hash_prefix: e.hash_prefix,
        })
        .collect()
}

/// Recursively materialize every child reachable from `regenerate_index` in DFS preorder.
/// Returns entries for all nested namespaces and memory records under `namespace`.
/// Stops only when an index cannot be regenerated (matching `load_children` behavior).
fn load_children_recursive(store: &MemoryStore, namespace: &str, depth: usize) -> Vec<TreeEntry> {
    let index = match regenerate_index(store, Path::new(namespace)) {
        Ok(index) => index,
        Err(_) => return Vec::new(),
    };
    let mut result = Vec::new();
    for e in &index.entries {
        let child_path = join_path(namespace, &e.name);
        let entry = TreeEntry {
            depth,
            kind: match e.kind {
                mmu_core::index::EntryKind::Dir => TreeEntryKind::Dir,
                mmu_core::index::EntryKind::Memory => TreeEntryKind::Memory,
            },
            name: e.name.clone(),
            path: child_path.clone(),
            summary: e.summary.clone(),
            expanded: false,
            child_count: e.child_count,
            recursive_record_count: e.recursive_record_count,
            content_bytes: e.content_bytes,
            token_estimate: e.token_estimate,
            revision: e.revision,
            last_write: e.last_write.clone(),
            hash_prefix: e.hash_prefix.clone(),
        };
        result.push(entry);
        if e.kind == mmu_core::index::EntryKind::Dir {
            let children = load_children_recursive(store, &child_path, depth + 1);
            result.extend(children);
        }
    }
    result
}

fn compute_all_indices(entries: &[TreeEntry]) -> Vec<usize> {
    (0..entries.len()).collect()
}

/// Builds the ancestor closure for a set of entry indices: for each index,
/// ensures every ancestor prefix (by depth stack) is also included, so tree
/// connectors remain intact. Also includes the root synthetic index marker.
fn ancestor_closure(entries: &[TreeEntry], indices: &[usize]) -> Vec<usize> {
    let mut result = BTreeSet::new();
    for &idx in indices {
        result.insert(idx);
        // Walk ancestors by depth
        let target_depth = entries[idx].depth;
        let mut cursor = idx;
        while cursor > 0 {
            cursor -= 1;
            if entries[cursor].depth < entries[idx].depth
                && (cursor == 0 || entries[cursor - 1].depth < entries[cursor].depth)
            {
                // Found parent: depth decreased
                if entries[cursor].depth < target_depth && result.insert(cursor) {
                    // Continue walking up from parent
                    let pd = entries[cursor].depth;
                    let mut pc = cursor;
                    while pc > 0 {
                        pc -= 1;
                        if entries[pc].depth < pd {
                            result.insert(pc);
                            break;
                        }
                    }
                }
            }
        }
    }
    result.into_iter().collect()
}

impl TuiState {
    /// Builds the initial state showing only the root namespace's direct
    /// children, all collapsed.
    pub fn open(store: &MemoryStore) -> Self {
        let entries = load_children(store, "", 0);
        let all = compute_all_indices(&entries);
        TuiState {
            entries,
            visible: all.clone(),
            display: all,
            selected_path: None,
            selected: 0,
        }
    }

    /// Returns the currently selected entry, if any.
    pub fn selected_entry(&self) -> Option<&TreeEntry> {
        self.entries.get(self.selected)
    }

    /// Returns the path of the currently selected entry, if any.
    pub fn selected_path_str(&self) -> Option<&str> {
        self.selected_path.as_deref()
    }

    fn sync_selected_from_path(&mut self) {
        if let Some(ref path) = self.selected_path {
            if let Some(idx) = self.entries.iter().position(|e| e.path == *path) {
                self.selected = idx;
                return;
            }
        }
        // Path not found: clamp to last visible
        if !self.visible.is_empty() {
            self.selected = self.visible[self.visible.len() - 1];
            self.selected_path = self.entries.get(self.selected).map(|e| e.path.clone());
        } else {
            self.selected = 0;
            self.selected_path = None;
        }
    }

    /// Move selection down through visible entries.
    pub fn move_down(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let current_vis = self
            .visible
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0);
        let next_vis = if current_vis + 1 < self.visible.len() {
            current_vis + 1
        } else {
            0 // wrap to top
        };
        self.selected = self.visible[next_vis];
        self.selected_path = self.entries.get(self.selected).map(|e| e.path.clone());
    }

    /// Move selection up through visible entries.
    pub fn move_up(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let current_vis = self
            .visible
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0);
        let prev_vis = if current_vis > 0 {
            current_vis - 1
        } else {
            self.visible.len() - 1 // wrap to bottom
        };
        self.selected = self.visible[prev_vis];
        self.selected_path = self.entries.get(self.selected).map(|e| e.path.clone());
    }

    /// Returns the set of paths for currently expanded directories.
    pub fn expanded_paths(&self) -> BTreeSet<String> {
        self.entries
            .iter()
            .filter(|e| e.expanded)
            .map(|e| e.path.clone())
            .collect()
    }

    /// Rebuilds the tree, preserving expansion state, restoring selection
    /// by path, and optionally applying a filter.
    pub fn reopen(
        store: &MemoryStore,
        expanded: &BTreeSet<String>,
        filter_path: Option<&str>,
    ) -> Self {
        // When a filter is active, use recursive materialization so nested
        // records are discoverable without manual ancestor expansion.
        let has_filter = filter_path.is_some_and(|f| !f.is_empty());

        let entries = if has_filter {
            load_children_recursive(store, "", 0)
        } else {
            load_children(store, "", 0)
        };
        let mut state = TuiState {
            entries,
            visible: Vec::new(),
            display: Vec::new(),
            selected_path: None,
            selected: 0,
        };

        if !has_filter {
            // Restore expansion for each stored path that still exists
            for path in expanded {
                state.reveal_path(store, path);
            }
            state.visible = compute_all_indices(&state.entries);
            state.display = state.visible.clone();
        } else {
            // Apply filter over recursively materialized entries
            let f_lower = filter_path.unwrap_or("").to_lowercase();
            state.visible = state
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    e.name.to_lowercase().contains(&f_lower)
                        || e.path.to_lowercase().contains(&f_lower)
                        || e.summary.to_lowercase().contains(&f_lower)
                })
                .map(|(i, _)| i)
                .collect();
            state.display = ancestor_closure(&state.entries, &state.visible);
            // When filtering, set `expanded` only for paths that belong to the expanded set
            for entry in &mut state.entries {
                if expanded.contains(&entry.path) {
                    entry.expanded = true;
                }
            }
        }

        state.sync_selected_from_path();
        state
    }

    /// Lazily expands directories along the given path so the leaf becomes
    /// visible. Returns true if any expansion occurred. Never collapses
    /// anything. No-op for paths that don't exist in the store.
    pub fn reveal_path(&mut self, store: &MemoryStore, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        let parts: Vec<&str> = path.split('/').collect();
        let mut changed = false;

        // Walk from top-level namespace inward, expanding each needed dir
        let mut prefix = String::new();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                prefix.push('/');
            }
            prefix.push_str(part);

            // Check if this prefix is already in entries as a collapsed dir
            let already_expanded = self.entries.iter().any(|e| e.path == prefix && e.expanded);

            if already_expanded {
                continue;
            }

            // Is this entry a collapsed dir that we need to expand?
            if let Some(idx) = self.entries.iter().position(|e| e.path == prefix) {
                if self.entries[idx].kind == TreeEntryKind::Dir && !self.entries[idx].expanded {
                    // Expand it
                    let namespace = self.entries[idx].path.clone();
                    let depth = self.entries[idx].depth;
                    let children = load_children(store, &namespace, depth + 1);
                    self.entries[idx].expanded = true;
                    let insert_at = idx + 1;
                    for (offset, child) in children.into_iter().enumerate() {
                        self.entries.insert(insert_at + offset, child);
                    }
                    changed = true;
                }
            }
        }

        if changed {
            self.visible = compute_all_indices(&self.entries);
            self.display = self.visible.clone();
        }

        changed
    }

    /// Expands the selected directory in place, inserting its children
    /// immediately after it, or collapses it if already expanded (removing
    /// its previously-inserted descendants). No-op for memory-record rows.
    pub fn toggle_expand(&mut self, store: &MemoryStore) {
        let Some(entry) = self.entries.get(self.selected) else {
            return;
        };
        if entry.kind != TreeEntryKind::Dir {
            return;
        }

        if entry.expanded {
            let depth = entry.depth;
            let collapse_at = self.selected;
            let mut end = collapse_at + 1;
            while end < self.entries.len() && self.entries[end].depth > depth {
                end += 1;
            }
            self.entries.drain(collapse_at + 1..end);
            self.entries[collapse_at].expanded = false;
        } else {
            let namespace = entry.path.clone();
            let depth = entry.depth;
            let children = load_children(store, &namespace, depth + 1);
            self.entries[self.selected].expanded = true;
            let insert_at = self.selected + 1;
            for (offset, child) in children.into_iter().enumerate() {
                self.entries.insert(insert_at + offset, child);
            }
        }

        // After expansion/collapse, always rebuild visible and display.
        // Filtering is a separate concern applied by TuiApp::apply_filter
        // or reopen; TuiState itself does not carry a filter.
        self.visible = compute_all_indices(&self.entries);
        self.display = self.visible.clone();

        // Clamp selection
        if self.selected >= self.entries.len() && !self.entries.is_empty() {
            self.selected = self.entries.len() - 1;
            self.selected_path = self.entries.get(self.selected).map(|e| e.path.clone());
        }
    }

    /// Trashes the selected memory record and removes its row from the tree.
    pub fn delete_selected(&mut self, store: &MemoryStore) -> bool {
        let path = {
            let entry = match self.entries.get(self.selected) {
                Some(e) => e,
                None => return false,
            };
            if entry.kind != TreeEntryKind::Memory {
                return false;
            }
            entry.path.clone()
        };
        if store.trash_record(Path::new(&path)).is_err() {
            return false;
        }
        self.entries.remove(self.selected);
        // Rebuild visible/display from scratch (filter state is caller's
        // responsibility via TuiApp::apply_filter or reopen).
        self.visible = compute_all_indices(&self.entries);
        self.display = self.visible.clone();
        if self.selected >= self.entries.len() && self.selected > 0 {
            self.selected -= 1;
        }
        self.selected_path = self.entries.get(self.selected).map(|e| e.path.clone());
        true
    }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn open_lists_direct_root_children_only() {
        let (store, dir) = temp_store();
        seed(&store, "blockchain/security/audit/REENTRANCY", "S", "C");
        seed(&store, "a/RECORD", "S2", "C2");

        let state = TuiState::open(&store);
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

        let state = TuiState::open(&store);
        assert_eq!(state.visible.len(), state.entries.len());
        assert_eq!(state.display.len(), state.entries.len());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn navigate_through_visible_matches_entries_by_default() {
        let (store, dir) = temp_store();
        seed(&store, "a/ONE", "S", "C");
        seed(&store, "b/TWO", "S", "C");

        let mut state = TuiState::open(&store);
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

        let mut state = TuiState::open(&store);
        assert!(state.expanded_paths().is_empty());

        state.toggle_expand(&store);
        let paths = state.expanded_paths();
        assert!(paths.contains("a"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reveal_path_expands_ancestors() {
        let (store, dir) = temp_store();
        seed(&store, "alpha/beta/gamma/REC", "S", "C");

        let mut state = TuiState::open(&store);
        assert_eq!(state.entries.len(), 1);
        assert_eq!(state.entries[0].name, "alpha");

        state.reveal_path(&store, "alpha/beta/gamma/REC");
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

        let mut state = TuiState::open(&store);
        state.reveal_path(&store, "alpha/beta/REC");
        let expanded = state.expanded_paths();

        let reopened = TuiState::reopen(&store, &expanded, None);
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

        let mut state = TuiState::open(&store);
        assert_eq!(state.entries.len(), 1);
        assert_eq!(state.entries[0].name, "blockchain");

        state.toggle_expand(&store);
        assert_eq!(state.entries.len(), 3);
        assert!(state.entries[0].expanded);
        assert_eq!(state.entries[1].name, "perf");
        assert_eq!(state.entries[1].depth, 1);
        assert_eq!(state.entries[2].name, "security");

        state.toggle_expand(&store);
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
        let state = TuiState::reopen(&store, &empty, Some("eye_symmetry"));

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
        let state2 = TuiState::reopen(&store, &empty, None);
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

        let mut state = TuiState::open(&store);
        state.toggle_expand(&store);
        state.move_down();

        let removed = state.delete_selected(&store);
        assert!(removed);
        let names: Vec<&str> = state.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["a", "TWO"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
