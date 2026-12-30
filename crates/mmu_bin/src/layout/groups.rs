use crate::layout::{RadialSector, ScreenLayout};
use crate::text::format_compact_quantity;
use crate::tui::topology::{DisplayNode, DisplayTopology};
use crate::tui_state;

/// A rendered directory group for one top-level namespace.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct DirectoryGroup {
    pub(crate) heading: String,
    pub(crate) toplevel_path: String,
    pub(crate) is_selected: bool,
    pub(crate) rows: Vec<DirectoryRow>,
    pub(crate) sector_index: usize,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct DirectoryRow {
    /// Display label (lowercase name)
    pub(crate) label: String,
    /// Indentation depth (cells)
    pub(crate) indent: u16,
    /// Whether this row is a memory record or directory
    pub(crate) is_record: bool,
    /// Whether this row is selected
    pub(crate) is_selected: bool,
    /// Value to display on the right side (compact quantity for memories, child_count for dirs)
    pub(crate) value: String,
    /// Whether this directory is expanded (used for disclosure arrow)
    pub(crate) expanded: bool,
    /// Node depth (for group-model logic)
    pub(crate) depth: u16,
}

impl ScreenLayout {
    pub(crate) fn build_groups(
        topology: &DisplayTopology,
        sectors: &[RadialSector],
        selected_path: Option<&str>,
        page: usize,
    ) -> Vec<DirectoryGroup> {
        let toplevel: Vec<(String, Vec<&DisplayNode>)> = {
            let mut result: Vec<(String, Vec<&DisplayNode>)> = Vec::new();
            let mut current_top: Option<String> = None;
            let mut current_nodes: Vec<&DisplayNode> = Vec::new();
            for node in &topology.nodes {
                if node.is_root {
                    continue;
                }
                if node.depth == 1 {
                    if let Some(label) = current_top.take() {
                        result.push((label, std::mem::take(&mut current_nodes)));
                    }
                    current_top = Some(node.path.split('/').next().unwrap_or("").to_string());
                    current_nodes.push(node);
                } else if current_top.is_some() {
                    current_nodes.push(node);
                }
            }
            if let Some(label) = current_top.take() {
                result.push((label, current_nodes));
            }
            result
        };

        let page_start = page * 8;
        let page_slice = &toplevel[page_start..toplevel.len().min(page_start + 8)];

        let mut groups: Vec<DirectoryGroup> = Vec::new();
        for (i, (toplevel_path, nodes)) in page_slice.iter().enumerate() {
            if i >= sectors.len() {
                break;
            }
            let is_selected =
                selected_path.is_some_and(|sp| sp.starts_with(toplevel_path.as_str()));

            // The first node in each group is the top-level heading.
            let top_node = nodes.first().copied().expect("group must have heading");
            let arrow = if top_node.expanded { "▾" } else { "▸" };
            let heading = format!(
                "{} {}/ {}",
                arrow,
                toplevel_path.to_lowercase(),
                top_node.child_count
            );

            // Descendant rows: skip the top-level heading (depth == 1), process depth >= 2.
            let mut rows: Vec<DirectoryRow> = Vec::new();
            let capacity = sectors[i].row_capacity;
            let mut omitted = 0usize;
            for node in nodes.iter().skip(1) {
                if rows.len() >= capacity {
                    omitted += 1;
                    continue;
                }
                if node.is_transient {
                    continue;
                }
                // Indentation: depth 1 heading not emitted, depth 2 has 0 indent, depth 3 has 2, etc.
                let indent = ((node.depth.saturating_sub(2)) as u16) * 2;
                let is_rec = node.kind == tui_state::TreeEntryKind::Memory;
                let is_sel = selected_path.is_some_and(|sp| sp == node.path);
                let (arrow, label) = if is_rec {
                    ("", node.label.to_lowercase())
                } else {
                    let arr = if node.expanded { "▾" } else { "▸" };
                    (arr, format!("{} ", node.label.to_lowercase()))
                };
                let display_label = if is_rec {
                    label
                } else {
                    format!("{} {}/", arrow, node.label.to_lowercase())
                };
                let value = if is_rec {
                    format_compact_quantity(node.content_bytes)
                } else {
                    node.child_count.to_string()
                };
                rows.push(DirectoryRow {
                    label: display_label,
                    indent,
                    is_record: is_rec,
                    is_selected: is_sel,
                    value,
                    expanded: node.expanded,
                    depth: node.depth as u16,
                });
            }

            // Overflow indicator
            if omitted > 0 {
                let indicator = format!("… +{} more", omitted);
                if rows.len() >= capacity {
                    // Replace last row with overflow if needed
                    if let Some(r) = rows.last_mut() {
                        r.label = indicator;
                        r.is_record = true;
                        r.value = String::new();
                    }
                } else {
                    rows.push(DirectoryRow {
                        label: indicator,
                        indent: 0,
                        is_record: true,
                        is_selected: false,
                        value: String::new(),
                        expanded: false,
                        depth: 2,
                    });
                }
            }

            groups.push(DirectoryGroup {
                heading,
                toplevel_path: toplevel_path.clone(),
                is_selected,
                rows,
                sector_index: i,
            });
        }
        groups
    }
}
