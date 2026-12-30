//! Activity events published for tool start and success.
use mmu_core::ActivityEventType;
use serde_json::Value;

impl crate::McpHandler {
    /// Publish activity events for a successful tool call. Errors are silently
    /// ignored so a missing/full activity socket never changes an MCP result.
    pub(crate) fn publish_activity(&self, name: &str, args: &Value, payload: &Value) {
        let events = activity_for_success(name, args, payload);
        for (event_type, path) in events {
            let _ = self.publisher.publish(event_type, &path);
        }
    }
}

fn read_events<'a>(paths: impl Iterator<Item = &'a Value>) -> Vec<(ActivityEventType, String)> {
    paths
        .map(|path| {
            let path = path.as_str().unwrap_or_default();
            (ActivityEventType::Read, path.to_string())
        })
        .collect()
}

/// Pure helper: given a tool name, its arguments, and the success payload,
/// return the activity events that should be published.
pub(crate) fn activity_for_success(
    name: &str,
    args: &Value,
    payload: &Value,
) -> Vec<(ActivityEventType, String)> {
    match name {
        "memory_read" => match payload.get("records").and_then(Value::as_array) {
            Some(records) => read_events(records.iter().map(|record| &record["path"])),
            None => read_events([&payload["path"]].into_iter()),
        },
        "memory_search" => {
            let path = payload
                .get("hits")
                .and_then(Value::as_array)
                .and_then(|hits| hits.first())
                .and_then(|hit| hit.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            vec![(ActivityEventType::Search, path.to_string())]
        }
        "memory_context_pack" => {
            let chunks = payload.get("chunks").and_then(Value::as_array);
            if let Some(chunks) = chunks {
                chunks
                    .iter()
                    .filter_map(|c| {
                        c.get("path")
                            .and_then(Value::as_str)
                            .map(|p| (ActivityEventType::Recall, p.to_string()))
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        "memory_write" | "memory_append" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_update" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Update, path.to_string())]
        }
        "memory_move" => {
            let from = args.get("from_path").and_then(Value::as_str).unwrap_or("");
            let to = args.get("to_path").and_then(Value::as_str).unwrap_or("");
            let mut events = Vec::with_capacity(2);
            if !from.is_empty() {
                events.push((ActivityEventType::Delete, from.to_string()));
            }
            if !to.is_empty() {
                events.push((ActivityEventType::Write, to.to_string()));
            }
            events
        }
        "memory_delete" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Delete, path.to_string())]
        }
        "memory_restore" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_purge" => {
            let trashed = args
                .get("trashed_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let clean = trashed.strip_prefix("trash/").unwrap_or(trashed);
            vec![(ActivityEventType::Delete, clean.to_string())]
        }
        "memory_history" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Recall, path.to_string())]
        }
        "memory_normalize" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("dry_run");
            let event = if action == "dry_run" {
                ActivityEventType::Recall
            } else {
                ActivityEventType::Update
            };
            let namespace = args
                .get("namespaces")
                .and_then(Value::as_array)
                .and_then(|values| values.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            vec![(event, namespace.to_string())]
        }
        "memory_list" | "memory_get_index" | "memory_validate" | "memory_reindex"
        | "memory_stats" => {
            let ns = args.get("namespace").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Recall, ns.to_string())]
        }
        "memory_changes" | "memory_agenda" | "memory_duplicates" | "memory_graph" => {
            let ns = args
                .get("namespace_filter")
                .and_then(Value::as_str)
                .unwrap_or("");
            vec![(ActivityEventType::Recall, ns.to_string())]
        }
        _ => Vec::new(),
    }
}

/// Pure helper: given a tool name and its arguments (the REQUEST, not the
/// response), return the activity-lifecycle events that should be started
/// before the tool executes. Mirrors `activity_for_success`'s field names,
/// but reads paths from `args` since the request-time path is known before
/// execution — only covers tools whose target path(s) are visible up front.
pub(crate) fn activity_for_start(name: &str, args: &Value) -> Vec<(ActivityEventType, String)> {
    match name {
        "memory_read" => match args.get("paths").and_then(Value::as_array) {
            Some(paths) => read_events(paths.iter()),
            None => read_events([&args["path"]].into_iter()),
        },
        "memory_write" | "memory_append" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_update" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Update, path.to_string())]
        }
        "memory_delete" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Delete, path.to_string())]
        }
        "memory_restore" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_purge" => {
            let trashed = args
                .get("trashed_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let clean = trashed.strip_prefix("trash/").unwrap_or(trashed);
            vec![(ActivityEventType::Delete, clean.to_string())]
        }
        "memory_move" => {
            let from = args.get("from_path").and_then(Value::as_str).unwrap_or("");
            let to = args.get("to_path").and_then(Value::as_str).unwrap_or("");
            let mut events = Vec::with_capacity(2);
            if !from.is_empty() {
                events.push((ActivityEventType::Delete, from.to_string()));
            }
            if !to.is_empty() {
                events.push((ActivityEventType::Write, to.to_string()));
            }
            events
        }
        "memory_normalize" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("dry_run");
            let event = if action == "dry_run" {
                ActivityEventType::Read
            } else {
                ActivityEventType::Update
            };
            let namespace = args
                .get("namespaces")
                .and_then(Value::as_array)
                .and_then(|values| values.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            vec![(event, namespace.to_string())]
        }
        _ => Vec::new(),
    }
}
