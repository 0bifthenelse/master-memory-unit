//! `memory_search` and `memory_context_pack`. Answers leave out fields that say nothing new.
use crate::arguments::arg_str;
use mmu_core::{build_context_pack, matching_lines, PathMeta};
use serde_json::{json, Value};

const SNIPPET_BYTES: usize = 160;
/// Enough to notice a changed text. `memory_read` with `metadata_only` returns the full hash.
const SHORT_HASH_CHARS: usize = 12;

fn add_task_fields(row: &mut Value, meta: &PathMeta) {
    if meta.record_type == "TASK" {
        row["type"] = json!(meta.record_type);
        row["status"] = json!(meta.status);
        row["date"] = json!(meta.date);
    }
}

impl crate::McpHandler {
    pub(crate) fn tool_memory_search(&mut self, args: &Value) -> Result<Value, String> {
        let query = arg_str(args, "query")?;
        let tag_filter = args.get("tag_filter").and_then(Value::as_str);
        let namespace_filter = args.get("namespace_filter").and_then(Value::as_str);
        let include_content = args
            .get("include_content")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(10) as usize;
        let cursor = args.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize;

        let (index, index_source, index_generation) =
            self.search.fresh(&self.store, &self.policy)?;
        let results =
            index.search_ranked(&query, tag_filter, namespace_filter, max_results, cursor);
        let hits: Vec<Value> = results
            .hits
            .iter()
            .map(|hit| {
                let meta = hit.meta;
                let mut row = json!({
                    "path": meta.path,
                    "revision": meta.revision,
                    "summary": meta.summary,
                    "tags": meta.tags,
                });
                add_task_fields(&mut row, meta);
                if include_content {
                    row["content"] = json!(meta.content);
                } else {
                    let snippet = matching_lines(&meta.content, &results.terms, SNIPPET_BYTES);
                    row["snippet"] = json!(snippet);
                }
                row
            })
            .collect();

        let mut answer = json!({
            "index_generation": index_generation,
            "index_source": index_source,
        });
        answer["hits"] = Value::Array(hits);
        if !results.corrected.is_empty() {
            answer["corrected"] = json!(results.corrected);
        }
        if let Some(next_cursor) = results.next_cursor {
            answer["next_cursor"] = json!(next_cursor);
            answer["truncated"] = json!(true);
        }
        Ok(answer)
    }

    pub(crate) fn tool_memory_context_pack(&mut self, args: &Value) -> Result<Value, String> {
        let query = arg_str(args, "query")?;
        let tag_filter = args.get("tag_filter").and_then(Value::as_str);
        let namespace_filter = args.get("namespace_filter").and_then(Value::as_str);
        let max_tokens = args
            .get("max_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(2000);
        let max_results = args.get("max_results").and_then(Value::as_u64).unwrap_or(8) as usize;

        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;
        let pack = build_context_pack(
            index,
            &query,
            tag_filter,
            namespace_filter,
            max_tokens,
            max_results,
        );
        let chunks: Vec<Value> = pack
            .chunks
            .iter()
            .map(|chunk| {
                let meta = chunk.meta;
                let hash = &meta.content_sha256;
                let mut row = json!({
                    "path": meta.path,
                    "revision": meta.revision,
                    "summary": meta.summary,
                    "excerpt": chunk.excerpt,
                    "token_estimate": chunk.token_estimate,
                    "content_sha256": hash.get(..SHORT_HASH_CHARS).unwrap_or(hash),
                });
                add_task_fields(&mut row, meta);
                if chunk.is_partial() {
                    row["partial"] = json!(true);
                }
                row
            })
            .collect();
        let mut answer = json!({"estimated_tokens": pack.estimated_tokens});
        answer["chunks"] = Value::Array(chunks);
        if !pack.corrected.is_empty() {
            answer["corrected"] = json!(pack.corrected);
        }
        Ok(answer)
    }
}
