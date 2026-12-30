//! The search and context-pack tools.
use crate::arguments::arg_str;
use mmu_core::build_context_pack;
use serde_json::{json, Value};

impl crate::McpHandler {
    pub(crate) fn search_generation_now(&self) -> u64 {
        self.store.search_generation().unwrap_or(u64::MAX)
    }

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

        Ok(json!({
            "index_generation": index_generation,
            "index_source": index_source,
            "hits": results.hits.iter().map(|h| {
                let mut hit = json!({
                    "path": h.path,
                    "score": h.score,
                    "summary": h.summary,
                    "tags": h.tags,
                    "revision": h.revision,
                    "snippet": h.snippet,
                    "type": h.record_type,
                });
                if h.record_type == "TASK" {
                    hit["status"] = json!(h.status);
                    hit["date"] = json!(h.date);
                }
                if include_content {
                    if let Some(meta) = index.exact_path(&h.path) {
                        hit["content"] = json!(meta.content);
                    }
                }
                hit
            }).collect::<Vec<_>>(),
            "next_cursor": results.next_cursor,
            "truncated": results.truncated,
        }))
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

        let (index, index_source, index_generation) =
            self.search.fresh(&self.store, &self.policy)?;
        let pack = build_context_pack(
            index,
            &query,
            tag_filter,
            namespace_filter,
            max_tokens,
            max_results,
        );

        Ok(json!({
            "index_generation": index_generation,
            "index_source": index_source,
            "cache_key": pack.cache_key,
            "query_fingerprint": pack.query_fingerprint,
            "estimated_tokens": pack.estimated_tokens,
            "dependency_fingerprint": pack.dependency_fingerprint,
            "created_at": pack.created_at,
            "chunks": pack.chunks.iter().map(|c| {
                let mut chunk = json!({
                    "path": c.path,
                    "revision": c.revision,
                    "content_sha256": c.content_sha256,
                    "summary": c.summary,
                    "excerpt": c.excerpt,
                    "token_estimate": c.token_estimate,
                });
                if let Some(meta) = index.exact_path(&c.path) {
                    chunk["type"] = json!(meta.record_type);
                    if meta.record_type == "TASK" {
                        chunk["status"] = json!(meta.status);
                        chunk["date"] = json!(meta.date);
                    }
                }
                chunk
            }).collect::<Vec<_>>(),
        }))
    }
}
