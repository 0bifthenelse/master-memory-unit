//! Argument parsing and canonicalization, and reserved namespace checks.
use crate::McpHandler;
use mmu_core::resolve_input_path;
use serde_json::{json, Value};

impl McpHandler {
    /// Rejects paths that target the reserved `unit` namespace or any path
    /// beneath it. Uses string-based comparison so it works for paths that
    /// may not yet exist on disk (e.g., new write targets).
    pub(crate) fn check_not_reserved(&self, path: &str) -> Result<(), String> {
        let normalized = path.trim_matches('/');
        if normalized == "unit" || normalized.starts_with("unit/") {
            return Err(format!(
                "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace.",
                path
            ));
        }
        // Also check via canonical policy for already-existing paths
        let full_path = self.store.root().join(path);
        if full_path.exists() {
            if let Err(e) = self.policy.check_memory_path(&full_path) {
                return Err(format!(
                    "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace. {}",
                    path, e
                ));
            }
        }
        Ok(())
    }

    /// Rejects namespaces that target the reserved directory. Uses string
    /// comparison for nonexistent paths.
    pub(crate) fn check_namespace_not_reserved(&self, namespace: &str) -> Result<(), String> {
        let normalized = namespace.trim_matches('/');
        if normalized == "unit" || normalized.starts_with("unit/") {
            return Err(format!(
                "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace.",
                namespace
            ));
        }
        if !normalized.is_empty() {
            let full_path = self.store.root().join(normalized);
            if full_path.exists() {
                if let Err(e) = self.policy.check_memory_path(&full_path) {
                    return Err(format!(
                        "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace. {}",
                        namespace, e
                    ));
                }
            }
        }
        Ok(())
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
        "memory_search" | "memory_context_pack" => (&[], &["namespace_filter"]),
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
    Ok(canonical)
}
