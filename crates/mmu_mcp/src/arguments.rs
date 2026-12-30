//! Argument parsing and canonicalization, and reserved namespace checks.
use crate::McpHandler;
use mmu_core::resolve_input_path;
use serde_json::{json, Value};

/// Returns the refusal message when `path` starts with the reserved `unit`
/// namespace, ignoring leading and repeated slashes and `.` segments.
/// Directory components are compared without ASCII case, while a single
/// component must be the lowercase directory name so a root record named
/// `UNIT` remains a memory record.
pub(crate) fn reserved_path_refusal(path: &str) -> Option<String> {
    let mut segments = path
        .trim_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".");
    let first = segments.next()?;
    let reserved = if segments.next().is_some() {
        first.eq_ignore_ascii_case("unit")
    } else {
        first == "unit"
    };
    reserved.then(|| {
        format!(
            "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace.",
            path
        )
    })
}

impl McpHandler {
    /// Rejects paths that target the reserved `unit` namespace or any path
    /// beneath it.
    pub(crate) fn check_not_reserved(&self, path: &str) -> Result<(), String> {
        reserved_path_refusal(path).map_or(Ok(()), Err)
    }

    /// Rejects namespaces that target the reserved directory.
    pub(crate) fn check_namespace_not_reserved(&self, namespace: &str) -> Result<(), String> {
        self.check_not_reserved(namespace)
    }
}

pub(crate) fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| format!("missing required argument '{key}'"))
}

/// Canonicalizes every path argument of `name` before any other check:
/// ASCII case is fixed, invalid names fail with a suggested valid path.
pub(crate) fn canonicalize_path_args(name: &str, args: &Value) -> Result<Value, String> {
    let (record_keys, namespace_keys): (&[&str], &[&str]) = match name {
        "memory_read" | "memory_write" | "memory_append" | "memory_update" | "memory_delete"
        | "memory_restore" | "memory_history" => (&["path"], &[]),
        "memory_move" => (&["from_path", "to_path"], &[]),
        "memory_purge" => (&["trashed_path"], &[]),
        "memory_list" | "memory_get_index" | "memory_validate" | "memory_reindex"
        | "memory_stats" | "memory_prune_empty" => (&[], &["namespace"]),
        "memory_search"
        | "memory_context_pack"
        | "memory_changes"
        | "memory_agenda"
        | "memory_duplicates" => (&[], &["namespace_filter"]),
        "memory_graph" => (&["path"], &["namespace_filter"]),
        _ => (&[], &[]),
    };
    let mut canonical = args.clone();
    for (keys, final_is_file) in [(record_keys, true), (namespace_keys, false)] {
        for key in keys {
            if let Some(raw) = args.get(*key).and_then(Value::as_str) {
                canonical[*key] = json!(resolve_input_path(raw, final_is_file)?);
            }
        }
    }
    if name == "memory_read" {
        let paths = canonical.get_mut("paths").and_then(Value::as_array_mut);
        for path in paths.into_iter().flatten() {
            if let Some(raw) = path.as_str() {
                *path = json!(resolve_input_path(raw, true)?);
            }
        }
    }
    Ok(canonical)
}
