//! `memory_initialize`, listing, index reads, record reads, stats and history.
use crate::arguments::arg_str;
use crate::SERVER_VERSION;
use mmu_core::{regenerate_index, IndexFile};
use serde_json::{json, Value};
use std::path::Path;

impl crate::McpHandler {
    pub(crate) fn tool_memory_initialize(&self) -> Result<Value, String> {
        Ok(json!({
            "root": self.store.root().display().to_string(),
            "version": SERVER_VERSION,
            "authoritative": true,
            "deterministic": true,
            "ai_used": false,
            "short_memory_endpoint": std::env::var("MMU_SHORT_REDIS_ADDR").unwrap_or_else(|_| "redis+unix:///run/mmu-stm/REDIS.SOCK".to_string()),
            "last_read": self.last_read.as_json(),
        }))
    }

    pub(crate) fn tool_memory_list(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let mut index =
            regenerate_index(&self.store, Path::new(&namespace)).map_err(|e| e.to_string())?;
        if namespace.is_empty() {
            index
                .entries
                .retain(|e| !mmu_core::default_skip_top_level_dirs().contains(&e.name.as_str()));
            index.direct_dir_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Dir))
                .count() as u64;
            index.direct_memory_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Memory))
                .count() as u64;
        }
        Ok(index_summary(&index))
    }

    pub(crate) fn tool_memory_get_index(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let dir = self
            .store
            .resolve_dir(Path::new(&namespace))
            .map_err(|e| e.to_string())?;
        let raw = std::fs::read_to_string(dir.join("INDEX"))
            .map_err(|_| format!("no INDEX at namespace '{namespace}'"))?;
        let index = IndexFile::parse(&raw).ok_or("malformed INDEX file")?;
        Ok(index_summary(&index))
    }

    pub(crate) fn tool_memory_read(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let metadata_only = args
            .get("metadata_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let summary_only = args
            .get("summary_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_bytes = args
            .get("max_bytes")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        let max_tokens = args
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        let cursor = args.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize;
        let expected_revision = args
            .get("expected_revision")
            .and_then(Value::as_u64)
            .map(|n| n as u32);

        let record = self
            .store
            .read_record_with_touch(Path::new(&path), "agent:mcp", expected_revision)
            .map_err(|e| e.to_string())?;

        let mut base = json!({
            "path": record.path,
            "revision": record.revision,
            "summary": record.summary,
            "tags": record.tags.iter().map(|tag| tag.to_ascii_uppercase()).collect::<Vec<_>>(),
            "content_sha256": record.content_sha256,
            "content_bytes": record.content_bytes,
            "token_estimate": record.token_estimate,
            "last_read": record.last_read,
            "last_read_by": record.last_read_by,
            "last_write": record.last_write,
            "type": record.record_type,
        });
        if record.record_type == "TASK" {
            base["status"] = json!(record.status);
            base["date"] = json!(record.date);
        }

        if metadata_only {
            return Ok(base);
        }
        if summary_only {
            let mut obj = base.as_object().cloned().unwrap_or_default();
            obj.insert("mode".to_string(), json!("summary_only"));
            return Ok(Value::Object(obj));
        }

        let mut start = cursor.min(record.content.len());
        while start > 0 && !record.content.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = record.content.len();
        if let Some(limit) = max_bytes {
            end = (start + limit).min(end);
        }
        if let Some(limit) = max_tokens {
            end = end.min((start + limit.saturating_mul(4)).min(record.content.len()));
        }
        while end > start && !record.content.is_char_boundary(end) {
            end -= 1;
        }
        let content = record.content[start..end].to_string();
        let truncated = end < record.content.len();

        let mut obj = base.as_object().cloned().unwrap_or_default();
        obj.insert("content".to_string(), json!(content));
        obj.insert("cursor".to_string(), json!(start));
        obj.insert(
            "next_cursor".to_string(),
            json!(if truncated { end } else { 0 }),
        );
        obj.insert("truncated".to_string(), json!(truncated));
        Ok(Value::Object(obj))
    }

    pub(crate) fn tool_memory_stats(&self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.check_namespace_not_reserved(namespace)?;
        let mut index =
            regenerate_index(&self.store, Path::new(namespace)).map_err(|e| e.to_string())?;

        if namespace.is_empty() {
            if let Ok(unit_index) = regenerate_index(&self.store, Path::new("unit")) {
                index.recursive_memory_count = index
                    .recursive_memory_count
                    .saturating_sub(unit_index.recursive_memory_count);
                index.recursive_bytes = index
                    .recursive_bytes
                    .saturating_sub(unit_index.recursive_bytes);
                index.recursive_tokens = index
                    .recursive_tokens
                    .saturating_sub(unit_index.recursive_tokens);
            }
            index
                .entries
                .retain(|e| !mmu_core::default_skip_top_level_dirs().contains(&e.name.as_str()));
            index.direct_dir_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Dir))
                .count() as u64;
            index.direct_memory_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Memory))
                .count() as u64;
        }

        Ok(json!({
            "namespace": index.namespace,
            "recursive_memory_count": index.recursive_memory_count,
            "recursive_bytes": index.recursive_bytes,
            "recursive_tokens": index.recursive_tokens,
            "direct_dir_count": index.direct_dir_count,
            "direct_memory_count": index.direct_memory_count,
        }))
    }

    pub(crate) fn tool_memory_history(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let history = mmu_core::history_for_path(&self.store, &path).map_err(|e| e.to_string())?;

        Ok(json!({
            "path": path,
            "entries": history.iter().map(|(timestamp, entry)| json!({
                "timestamp": timestamp,
                "operation": entry.operation,
                "agent": entry.agent,
                "old_revision": entry.old_revision,
                "old_hash_prefix": entry.old_hash_prefix,
                "new_revision": entry.new_revision,
                "new_hash_prefix": entry.new_hash_prefix,
                "result": entry.result,
            })).collect::<Vec<_>>(),
        }))
    }
}

fn index_summary(index: &IndexFile) -> Value {
    json!({
        "namespace": index.namespace,
        "parent_namespace": index.parent_namespace,
        "direct_dir_count": index.direct_dir_count,
        "direct_memory_count": index.direct_memory_count,
        "recursive_memory_count": index.recursive_memory_count,
        "recursive_bytes": index.recursive_bytes,
        "recursive_tokens": index.recursive_tokens,
        "entries": index.entries.iter().map(|e| json!({
            "kind": format!("{:?}", e.kind),
            "name": e.name,
            "summary": e.summary,
            "tags": e.tags,
            "revision": e.revision,
            "bytes": e.content_bytes,
            "tokens": e.token_estimate,
            "last_write": e.last_write,
        })).collect::<Vec<_>>(),
    })
}
