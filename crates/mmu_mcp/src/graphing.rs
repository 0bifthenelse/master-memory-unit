//! `memory_graph`: how records are tied, as a list for agents or as a picture for people.
use mmu_core::graph::list::list_graph;
use mmu_core::graph::picture::{draw_graph, Glyphs};
use mmu_core::graph::{build_graph, Scope};
use serde_json::{json, Value};

impl crate::McpHandler {
    pub(crate) fn tool_memory_graph(&mut self, args: &Value) -> Result<Value, String> {
        let text = |name: &str| {
            let value = args.get(name).and_then(Value::as_str);
            value.filter(|value| !value.trim().is_empty())
        };
        let number = |name: &str, default: u64, min: u64, max: u64| {
            let value = args.get(name).and_then(Value::as_u64);
            value.unwrap_or(default).clamp(min, max) as usize
        };
        let folder = text("namespace_filter");
        let scope = match (text("query"), text("path"), folder) {
            (Some(_), Some(_), _) => {
                return Err("INVALID_GRAPH: give query or path, not both".to_string())
            }
            (Some(words), None, folder) => Scope::Query { words, folder },
            (None, Some(path), _) => Scope::Record(path),
            (None, None, Some(folder)) => Scope::Folder(folder),
            (None, None, None) => Scope::Store,
        };
        let is_picture = args.get("picture").and_then(Value::as_bool) == Some(true);
        let width = number("width", 80, 28, 200);

        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;
        if let Scope::Record(path) = scope {
            if index.exact_path(path).is_none() {
                return Err(format!("record not found: {path}"));
            }
        }
        let graph = build_graph(index, scope, number("max_results", 24, 2, 60));
        let drawing = if is_picture {
            // Without records, the reason takes the place of the picture.
            draw_graph(&graph, width, Glyphs::ASCII)
                .map_or_else(|reason| reason, |picture| picture.to_text())
        } else {
            list_graph(&graph)
        };
        Ok(json!({
            "records": graph.nodes.len(),
            "ties": graph.ties.len(),
            "hidden_records": graph.hidden_count,
            "graph": drawing,
        }))
    }
}
