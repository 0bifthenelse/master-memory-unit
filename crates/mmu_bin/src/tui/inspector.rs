use crate::activity::{ActivityIndicator, RecentActivityTracker};
use crate::tui_state::{TreeEntry, TreeEntryKind};
use mmu_core::path_policy::PathPolicy;
use mmu_core::persistent::MemoryStore;
use std::time::Instant;

/// Structured facts for the inspector panel. Each field is optional
/// so the renderer can display aligned label/value rows without parsing.
#[derive(Debug, Clone)]
pub struct InspectorFacts {
    pub path: String,
    pub kind: &'static str,
    pub activity: String,
    pub bytes: Option<u64>,
    pub tokens: Option<u64>,
    pub last_write: Option<String>,
    pub entries: Option<usize>,
    pub summary: Option<String>,
    pub hash_prefix: Option<String>,
}

/// Formats the detail panel facts for a tree entry.
pub fn format_detail(
    _store: &MemoryStore,
    entry: &TreeEntry,
    _policy: &PathPolicy,
    activity: &RecentActivityTracker,
) -> InspectorFacts {
    let now = Instant::now();
    let indicator = activity.indicator_for(&entry.path, now);
    let activity_str = match indicator {
        ActivityIndicator::None => "None".to_string(),
        ActivityIndicator::Strong(phase) => format!("Strong ({:?})", phase),
        ActivityIndicator::Dim => "Fading".to_string(),
        ActivityIndicator::Aggregated(phase) => format!("Child Active ({:?})", phase),
    };

    let kind_str = match entry.kind {
        TreeEntryKind::Dir => "Namespace",
        TreeEntryKind::Memory => "Record",
    };

    // Use TreeEntry's index metadata fields to avoid re-reading the store.
    let bytes = if entry.content_bytes > 0 {
        Some(entry.content_bytes)
    } else {
        None
    };
    let tokens = if entry.token_estimate > 0 {
        Some(entry.token_estimate)
    } else {
        None
    };
    let last_write = if entry.last_write.is_empty() {
        None
    } else {
        Some(entry.last_write.clone())
    };
    let hash_prefix = if entry.hash_prefix.is_empty() {
        None
    } else {
        Some(entry.hash_prefix.clone())
    };

    let entries = if entry.kind == TreeEntryKind::Dir {
        Some(entry.child_count as usize)
    } else {
        None
    };

    InspectorFacts {
        path: entry.path.clone(),
        kind: kind_str,
        activity: activity_str,
        bytes,
        tokens,
        last_write,
        entries,
        summary: if entry.summary.is_empty() {
            None
        } else {
            Some(entry.summary.clone())
        },
        hash_prefix,
    }
}

/// Format the help text overlay.
pub fn help_text() -> &'static str {
    "j/k or up/down · move selection\n\
     enter · toggle expand/collapse\n\
     / · filter by name\n\
     g · graph of the selection\n\
     d · toggle inspector\n\
     x · trash record\n\
     r · refresh tree\n\
     a · toggle animation\n\
     ? or h · toggle help\n\
     q or esc · quit"
}
