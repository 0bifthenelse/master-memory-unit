//! `memory_initialize`, listing, index reads, record reads, stats and history.
use crate::arguments::arg_str;
use crate::SERVER_VERSION;
use mmu_core::{aggregate_index, IndexFile};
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
            "short_memory_endpoint": mmu_core::redis_addr().ok(),
            "last_read": self.last_read.as_json(),
        }))
    }

    pub(crate) fn tool_memory_list(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let mut index =
            aggregate_index(&self.store, Path::new(&namespace)).map_err(|e| e.to_string())?;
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
            .resolve_dir_for_read(Path::new(&namespace))
            .map_err(|e| e.to_string())?;
        let raw = std::fs::read_to_string(dir.join("INDEX"))
            .map_err(|_| format!("no INDEX at namespace '{namespace}'"))?;
        let index = IndexFile::parse(&raw).ok_or("malformed INDEX file")?;
        Ok(index_summary(&index))
    }

    pub(crate) fn tool_memory_read(&mut self, args: &Value) -> Result<Value, String> {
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

        let record = if metadata_only || summary_only {
            let record = self
                .store
                .read_record(Path::new(&path))
                .map_err(|e| e.to_string())?;
            if let Some(expected) = expected_revision {
                if record.revision != expected {
                    let conflict = mmu_core::StoreError::RevisionConflict {
                        expected,
                        actual: record.revision,
                    };
                    return Err(conflict.to_string());
                }
            }
            record
        } else {
            let record = self
                .store
                .read_record_with_touch(Path::new(&path), "agent:mcp", expected_revision)
                .map_err(|e| e.to_string())?;
            if let Some(timestamp) = &record.last_read {
                let request = self.last_read.current_request();
                self.last_read.complete(request, &record.path, timestamp);
            }
            record
        };

        let mut answer = json!({
            "path": record.path,
            "revision": record.revision,
            "summary": record.summary,
            "tags": record.tags.iter().map(|tag| tag.to_ascii_uppercase()).collect::<Vec<_>>(),
            "type": record.record_type,
            "last_write": record.last_write,
            "token_estimate": record.token_estimate,
        });
        if record.record_type == "TASK" {
            answer["status"] = json!(record.status);
            answer["date"] = json!(record.date);
        }
        if metadata_only {
            answer["content_sha256"] = json!(record.content_sha256);
            answer["content_bytes"] = json!(record.content_bytes);
            answer["last_read"] = json!(record.last_read);
            answer["last_read_by"] = json!(record.last_read_by);
        }
        if metadata_only || summary_only {
            return Ok(answer);
        }

        let mut start = cursor.min(record.content.len());
        while start > 0 && !record.content.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = record.content.len();
        if let Some(limit) = max_bytes {
            end = end.min(start.saturating_add(limit));
        }
        if let Some(limit) = max_tokens {
            end = end.min(start.saturating_add(limit.saturating_mul(4)));
        }
        while end > start && !record.content.is_char_boundary(end) {
            end -= 1;
        }
        answer["content"] = json!(record.content[start..end]);
        if end < record.content.len() {
            answer["next_cursor"] = json!(end);
            answer["truncated"] = json!(true);
        }
        Ok(answer)
    }

    pub(crate) fn tool_memory_stats(&self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.check_namespace_not_reserved(namespace)?;
        let mut index =
            aggregate_index(&self.store, Path::new(namespace)).map_err(|e| e.to_string())?;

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
