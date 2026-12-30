//! `memory_list` and `memory_stats`: the direct children of a namespace and its totals.
use crate::arguments::arg_str;
use mmu_core::{with_listing, Listing, Row};
use serde_json::{json, Value};

impl crate::McpHandler {
    /// Also answers `memory_get_index`.
    pub(crate) fn tool_memory_list(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.answer_listing(&namespace, list_answer)
    }

    pub(crate) fn tool_memory_stats(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.answer_listing(namespace, |listing| {
            json!({
                "namespace": listing.namespace,
                "recursive_memory_count": listing.record_count,
                "recursive_bytes": listing.bytes,
                "recursive_tokens": listing.tokens,
                "direct_dir_count": listing.dir_count,
                "direct_memory_count": listing.memory_count,
            })
        })
    }

    fn answer_listing(
        &mut self,
        namespace: &str,
        answer: impl FnOnce(&Listing) -> Value,
    ) -> Result<Value, String> {
        self.check_namespace_not_reserved(namespace)?;
        with_listing(
            &self.store,
            &self.policy,
            &mut self.search,
            namespace,
            answer,
        )
    }
}

fn list_answer(listing: &Listing) -> Value {
    let namespace = listing.namespace;
    let parent = namespace.rsplit_once('/').map_or("", |(parent, _)| parent);
    let mut answer = json!({
        "namespace": namespace,
        "parent_namespace": (!namespace.is_empty()).then_some(parent),
        "direct_dir_count": listing.dir_count,
        "direct_memory_count": listing.memory_count,
        "recursive_memory_count": listing.record_count,
        "recursive_bytes": listing.bytes,
        "recursive_tokens": listing.tokens,
    });
    answer["entries"] = listing.rows.values().map(row_answer).collect();
    answer
}

fn row_answer(row: &Row) -> Value {
    json!({
        "kind": if row.is_dir { "Dir" } else { "Memory" },
        "name": row.name,
        "summary": row.summary,
        "tags": row.tags,
        "revision": row.revision,
        "bytes": row.bytes,
        "tokens": row.tokens,
        "last_write": row.last_write,
    })
}
