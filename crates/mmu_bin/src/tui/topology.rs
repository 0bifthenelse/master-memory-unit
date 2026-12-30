use crate::activity::DeploymentFrame;
use crate::tui_state::{TreeEntry, TreeEntryKind, TuiState};
use std::collections::BTreeMap;

// ── Centered Tree Types ────────────────────────────────────────────────────

/// A single node in the display topology (what gets rendered).
#[derive(Debug, Clone)]
pub struct DisplayNode {
    pub path: String,
    pub label: String,
    pub depth: usize,
    pub kind: TreeEntryKind,
    pub expanded: bool,
    pub is_root: bool,
    pub is_transient: bool,
    /// Index of parent node in topology.nodes, for connector routing.
    pub parent_idx: Option<usize>,
    /// Whether this node has a next sibling (affects connector glyph).
    pub has_next_sibling: bool,
    /// Index metadata fields, set from canonical TreeEntry nodes.
    pub child_count: u64,
    pub content_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// The per-frame topology model: parent-linked nodes with layout-relevant metadata.
#[derive(Debug, Clone, Default)]
pub struct DisplayTopology {
    pub nodes: Vec<DisplayNode>,
}

impl DisplayTopology {
    /// Build a display topology from the current TuiState and deployment frames.
    /// Accepts a mutable side_assignment cache so canonical sides persist
    /// across frames without rebalancing.
    pub fn build(
        state: &TuiState,
        frames: &[DeploymentFrame],
        side_assignments: &mut BTreeMap<String, Side>,
    ) -> Self {
        let mut nodes: Vec<DisplayNode> = Vec::new();

        // ── Synthetic root ─────────────────────────────────────────
        nodes.push(DisplayNode {
            path: String::new(),
            label: "/MASTER/MEMORY".to_string(),
            depth: 0,
            kind: TreeEntryKind::Dir,
            expanded: true,
            is_root: true,
            is_transient: false,
            parent_idx: None,
            has_next_sibling: false,
            child_count: 0,
            content_bytes: 0,
        });

        // ── Pre-canonical for side assignment (root children only) ──
        let all_visible = state.visible.len() == state.entries.len();
        let display_indices: &[usize] = if !all_visible {
            &state.display
        } else {
            // shortcut: all entries are visible
            // We'll rebuild display as all indices
            &[]
        };
        let canonical_indices: Vec<usize> = if all_visible {
            (0..state.entries.len()).collect()
        } else {
            display_indices.to_vec()
        };

        // ── Side assignment with persistence ───────────────────────
        // Compute top-level paths that are currently present
        let mut present_toplevel: BTreeMap<String, &TreeEntry> = BTreeMap::new();
        for &idx in &canonical_indices {
            if let Some(entry) = state.entries.get(idx) {
                if entry.depth == 0 {
                    present_toplevel.entry(entry.path.clone()).or_insert(entry);
                }
            }
        }
        // Prune removed
        side_assignments.retain(|p, _| present_toplevel.contains_key(p));
        // Assign new ones
        let mut left_weight = 0usize;
        let mut right_weight = 0usize;
        let mut tie_next_left = true;
        for path in present_toplevel.keys() {
            if side_assignments.contains_key(path.as_str()) {
                continue;
            }
            let side = match left_weight.cmp(&right_weight) {
                std::cmp::Ordering::Less => Side::Left,
                std::cmp::Ordering::Greater => Side::Right,
                std::cmp::Ordering::Equal => {
                    let s = if tie_next_left {
                        Side::Left
                    } else {
                        Side::Right
                    };
                    tie_next_left = !tie_next_left;
                    s
                }
            };
            match side {
                Side::Left => left_weight += 1,
                Side::Right => right_weight += 1,
            }
            side_assignments.insert(path.clone(), side);
        }

        // ── Build canonical nodes with parent_idx via depth stack ──
        let mut depth_stack: Vec<(usize, usize)> = Vec::new(); // (node_idx, depth)
        depth_stack.push((0, 0)); // root

        for &idx in &canonical_indices {
            if let Some(entry) = state.entries.get(idx) {
                let node_depth = entry.depth + 1; // +1 for root
                                                  // Pop depth stack to find parent
                while depth_stack.len() > 1
                    && depth_stack.last().is_some_and(|&(_, d)| d >= node_depth)
                {
                    depth_stack.pop();
                }
                let parent_idx = depth_stack.last().map(|&(pi, _)| pi).unwrap_or(0);

                let node_idx = nodes.len();
                nodes.push(DisplayNode {
                    path: entry.path.clone(),
                    label: entry.name.to_uppercase(),
                    depth: node_depth,
                    kind: entry.kind,
                    expanded: entry.expanded,
                    is_root: false,
                    is_transient: false,
                    parent_idx: Some(parent_idx),
                    has_next_sibling: false,
                    child_count: entry.child_count,
                    content_bytes: entry.content_bytes,
                });
                depth_stack.push((node_idx, node_depth));
            }
        }

        // ── Assign has_next_sibling per parent ────────────────────
        for i in 0..nodes.len() {
            if nodes[i].is_root {
                continue;
            }
            let parent = nodes[i].parent_idx;
            // Check if any later node has same parent
            nodes[i].has_next_sibling = nodes[i + 1..]
                .iter()
                .any(|n| n.parent_idx == parent && !n.is_root);
        }

        // ── Merge deployment frames as transient nodes ──────────────
        let _live_route_active = !frames.is_empty();
        for frame in frames {
            let prefix_path = &*frame.path;
            if prefix_path.is_empty() {
                continue;
            }
            // Walk each path segment and add missing prefixes as transient
            let parts: Vec<&str> = prefix_path.split('/').collect();
            let mut accum = String::new();
            for (pi, part) in parts.iter().enumerate() {
                if !accum.is_empty() {
                    accum.push('/');
                }
                accum.push_str(part);
                // Check if this prefix already exists in canonical nodes
                let existing = nodes.iter().position(|n| n.path == accum && !n.is_root);
                let depth = pi + 1;
                if existing.is_none() && depth <= frame.visible_depth {
                    // Add as transient node
                    let parent_idx = if pi == 0 {
                        Some(0) // root
                    } else {
                        // Find the parent transient we just inserted (or existing)
                        let parent_path = if pi > 0 {
                            let mut p_path = parts[..pi].join("/");
                            if pi == 1 {
                                p_path = parts[0].to_string();
                            }
                            p_path
                        } else {
                            String::new()
                        };
                        nodes.iter().position(|n| n.path == parent_path)
                    };
                    nodes.push(DisplayNode {
                        path: accum.clone(),
                        label: part.to_string(),
                        depth,
                        kind: TreeEntryKind::Dir,
                        expanded: false,
                        is_root: false,
                        is_transient: true,
                        parent_idx,
                        has_next_sibling: false,
                        child_count: 0,
                        content_bytes: 0,
                    });
                }
            }
        }

        // ── Fix has_next_sibling for transient nodes ─────────────
        for i in 0..nodes.len() {
            if nodes[i].is_root {
                continue;
            }
            let parent = nodes[i].parent_idx;
            nodes[i].has_next_sibling = nodes[i + 1..]
                .iter()
                .any(|n| n.parent_idx == parent && !n.is_root);
        }

        DisplayTopology { nodes }
    }
}
