//! A graph as text for agents: each record with a number and its own ties.
use super::{Graph, NodeSize, TieKind};
use std::fmt::Write;

fn numbers(places: &[usize]) -> String {
    let numbers: Vec<String> = places.iter().map(|place| (place + 1).to_string()).collect();
    numbers.join(", ")
}

/// Numbers in place of paths keep the ties short, and models read a list of neighbours better than a list
/// of pairs: https://arxiv.org/html/2310.04560
pub fn list_graph(graph: &Graph) -> String {
    if let Some(text) = &graph.empty_text {
        return text.clone();
    }
    let mut out = graph.header.clone();
    for (place, node) in graph.nodes.iter().enumerate() {
        let size = match node.size {
            NodeSize::Revision(revision) => format!("r{revision}"),
            NodeSize::Records(count) => super::count_of(count, "record"),
        };
        let path = if node.path.is_empty() {
            "/"
        } else {
            &node.path
        };
        let mark = if node.is_marked { " hit" } else { "" };
        let mark = if graph.mark_text == Some("hit") {
            mark
        } else {
            ""
        };
        let summary = node.summary.replace(['\n', '\r'], " ");
        let _ = write!(
            out,
            "\n{} {path} {size} {}{mark} | {summary}",
            place + 1,
            node.tokens
        );
        let (mut names, mut named_by, mut alike) = (Vec::new(), Vec::new(), Vec::new());
        for tie in &graph.ties {
            let other = if tie.from == place { tie.to } else { tie.from };
            match &tie.kind {
                _ if tie.from != place && tie.to != place => {}
                TieKind::Names if tie.from == place => names.push(other),
                TieKind::Names => named_by.push(other),
                TieKind::Alike(words) => {
                    alike.push(format!("{} ({})", other + 1, words.join(" ")));
                }
            }
        }
        let mut parts = Vec::new();
        if !names.is_empty() {
            parts.push(format!("names {}", numbers(&names)));
        }
        if !named_by.is_empty() {
            parts.push(format!("named by {}", numbers(&named_by)));
        }
        if !alike.is_empty() {
            parts.push(format!("alike {}", alike.join(", ")));
        }
        if !parts.is_empty() {
            let _ = write!(out, "\n  {}", parts.join("; "));
        }
    }
    for missing in &graph.missing {
        let by = numbers(&missing.named_by);
        let _ = write!(out, "\nmissing: {}, named by {by}", missing.path);
    }
    out
}
