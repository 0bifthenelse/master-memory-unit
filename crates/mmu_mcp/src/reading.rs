//! `memory_initialize`, `memory_read` and `memory_history`.
use crate::arguments::arg_str;
use crate::SERVER_VERSION;
use mmu_core::{map_parallel, MemoryRecord, MemoryStore, StoreError};
use serde_json::{json, Value};
use std::path::Path;

const MAX_PATHS: usize = 20;
const WRONG_PATHS: &str = "INVALID_READ: give path, or paths with 1 to 20 names";

struct ReadOptions {
    metadata_only: bool,
    summary_only: bool,
    max_bytes: Option<usize>,
    max_tokens: Option<usize>,
    cursor: usize,
    expected_revision: Option<u32>,
}

impl ReadOptions {
    fn from_args(args: &Value) -> Self {
        let is_set = |key: &str| args.get(key).and_then(Value::as_bool).unwrap_or(false);
        let number = |key: &str| args.get(key).and_then(Value::as_u64);
        ReadOptions {
            metadata_only: is_set("metadata_only"),
            summary_only: is_set("summary_only"),
            max_bytes: number("max_bytes").map(|n| n as usize),
            max_tokens: number("max_tokens").map(|n| n as usize),
            cursor: number("cursor").unwrap_or(0) as usize,
            expected_revision: number("expected_revision").map(|n| n as u32),
        }
    }

    fn has_text(&self) -> bool {
        !self.metadata_only && !self.summary_only
    }
}

/// The argument, when it is there and not null.
fn given<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|value| !value.is_null())
}

/// The names in their order, each once.
fn distinct_paths(paths: &Value) -> Result<Vec<&str>, String> {
    let names: Option<Vec<&str>> = paths
        .as_array()
        .and_then(|names| names.iter().map(Value::as_str).collect());
    let names = names
        .filter(|names| (1..=MAX_PATHS).contains(&names.len()))
        .ok_or(WRONG_PATHS)?;
    let mut distinct = Vec::with_capacity(names.len());
    for name in names {
        if !distinct.contains(&name) {
            distinct.push(name);
        }
    }
    Ok(distinct)
}

fn read_one(
    store: &MemoryStore,
    path: &str,
    options: &ReadOptions,
) -> Result<MemoryRecord, String> {
    if options.has_text() {
        return store
            .read_record_with_touch(Path::new(path), "agent:mcp", options.expected_revision)
            .map_err(|e| e.to_string());
    }
    let record = store
        .read_record(Path::new(path))
        .map_err(|e| e.to_string())?;
    match options.expected_revision {
        Some(expected) if expected != record.revision => Err(StoreError::RevisionConflict {
            expected,
            actual: record.revision,
        }
        .to_string()),
        _ => Ok(record),
    }
}

fn record_answer(record: &MemoryRecord, options: &ReadOptions) -> Value {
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
    if options.metadata_only {
        answer["content_sha256"] = json!(record.content_sha256);
        answer["content_bytes"] = json!(record.content_bytes);
        answer["last_read"] = json!(record.last_read);
        answer["last_read_by"] = json!(record.last_read_by);
    }
    if !options.has_text() {
        return answer;
    }

    let mut start = options.cursor.min(record.content.len());
    while start > 0 && !record.content.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = record.content.len();
    if let Some(limit) = options.max_bytes {
        end = end.min(start.saturating_add(limit));
    }
    if let Some(limit) = options.max_tokens {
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
    answer
}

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

    pub(crate) fn tool_memory_read(&mut self, args: &Value) -> Result<Value, String> {
        let options = ReadOptions::from_args(args);
        let paths = match (given(args, "path"), given(args, "paths")) {
            (Some(_), None) => {
                let path = arg_str(args, "path")?;
                self.check_not_reserved(&path)?;
                let record = read_one(&self.store, &path, &options)?;
                self.note_read(&record, &options);
                return Ok(record_answer(&record, &options));
            }
            (None, Some(paths)) => distinct_paths(paths)?,
            _ => return Err(WRONG_PATHS.to_string()),
        };
        let needs_path = ["cursor", "max_bytes", "expected_revision"];
        if needs_path.iter().any(|key| given(args, key).is_some()) {
            return Err(
                "INVALID_READ: cursor, max_bytes and expected_revision need path".to_string(),
            );
        }
        for path in &paths {
            self.check_not_reserved(path)?;
        }
        Ok(self.read_many(&paths, options))
    }

    /// A record that cannot be read never hides the others.
    fn read_many(&mut self, paths: &[&str], mut options: ReadOptions) -> Value {
        // The budget is for all texts together, so it moves to `max_bytes`, which shrinks.
        options.max_bytes = options
            .max_tokens
            .take()
            .map(|limit| limit.saturating_mul(4));
        let results = map_parallel(paths, |path| read_one(&self.store, path, &options));
        let mut records = Vec::with_capacity(paths.len());
        let mut failed = Vec::new();
        for (path, result) in paths.iter().zip(results) {
            match result {
                Ok(record) => {
                    self.note_read(&record, &options);
                    let row = record_answer(&record, &options);
                    if let Some(limit) = &mut options.max_bytes {
                        *limit -= row["content"].as_str().map_or(0, str::len);
                    }
                    records.push(row);
                }
                Err(error) => failed.push(json!({"path": path, "error": error})),
            }
        }
        let mut answer = json!({});
        answer["records"] = Value::Array(records);
        if !failed.is_empty() {
            answer["failed"] = Value::Array(failed);
        }
        answer
    }

    /// Only a read of the text counts for `last_read` of `memory_initialize`.
    fn note_read(&mut self, record: &MemoryRecord, options: &ReadOptions) {
        if options.has_text() {
            if let Some(timestamp) = &record.last_read {
                let request = self.last_read.current_request();
                self.last_read.complete(request, &record.path, timestamp);
            }
        }
    }

    pub(crate) fn tool_memory_history(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(50) as usize;
        let history = mmu_core::history_for_path(&self.store, &path).map_err(|e| e.to_string())?;
        let newest = &history[history.len().saturating_sub(max_results)..];

        let mut answer = json!({
            "path": path,
            "entries": newest.iter().map(|(timestamp, entry)| json!({
                "timestamp": timestamp,
                "operation": entry.operation,
                "agent": entry.agent,
                "old_revision": entry.old_revision,
                "old_hash_prefix": entry.old_hash_prefix,
                "new_revision": entry.new_revision,
                "new_hash_prefix": entry.new_hash_prefix,
                "result": entry.result,
            })).collect::<Vec<_>>(),
        });
        if newest.len() < history.len() {
            answer["truncated"] = json!(true);
        }
        Ok(answer)
    }
}
