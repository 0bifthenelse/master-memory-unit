use mmu_core::{
    build_context_pack, compute_cache_key, pack_key, ContextPack, ShortEntry, ShortEntryType,
};
use serde_json::{json, Value};

use crate::{arg_str, ShortMcpHandler};

impl ShortMcpHandler {
    pub(super) fn tool_short_context_get(&mut self, args: &Value) -> Result<Value, String> {
        let cache_key = arg_str(args, "cache_key")?;
        let redis_key = pack_key(&cache_key);

        let entry = self
            .redis
            .get(&redis_key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no cached pack at '{redis_key}'"))?;

        Ok(json!({
            "cache_key": cache_key,
            "content": entry.content,
            "created_at": entry.created_at,
            "last_access": entry.last_access,
        }))
    }

    pub(super) fn tool_short_context_put(&mut self, args: &Value) -> Result<Value, String> {
        let cache_key = arg_str(args, "cache_key")?;
        let content = arg_str(args, "content")?;
        let agent = arg_str(args, "agent")?;
        let ttl_seconds = args.get("ttl_seconds").and_then(Value::as_u64);

        let mut entry = ShortEntry::new(ShortEntryType::Pack, cache_key.clone(), agent, content);
        entry.fingerprint = cache_key.clone();
        entry.ttl_seconds = ttl_seconds;

        let redis_key = pack_key(&cache_key);
        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "cache_key": cache_key,
            "redis_key": redis_key,
            "action": "cached",
        }))
    }

    pub(super) fn tool_short_context_build(&mut self, args: &Value) -> Result<Value, String> {
        let query = arg_str(args, "query")?;
        let tag_filter = args.get("tag_filter").and_then(Value::as_str);
        let namespace_filter = args.get("namespace_filter").and_then(Value::as_str);
        let max_tokens = args
            .get("max_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(500);
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(10) as usize;

        let normalized_query = query
            .split_whitespace()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let lookup_key = compute_cache_key(&normalized_query, namespace_filter, tag_filter);
        let redis_key = pack_key(&lookup_key);

        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;

        if let Some(entry) = self.redis.get(&redis_key).map_err(|e| e.to_string())? {
            if let Some(pack) = ContextPack::parse(&entry.content) {
                if pack.is_fresh(index) {
                    return Ok(context_pack_response(&pack, "hit"));
                }
            }
        }

        let pack = build_context_pack(
            index,
            &query,
            tag_filter,
            namespace_filter,
            max_tokens,
            max_results,
        );

        let mut cache_entry = ShortEntry::new(
            ShortEntryType::Pack,
            pack.cache_key.clone(),
            "agent:short_context_build".to_string(),
            pack.serialize(),
        );
        cache_entry.fingerprint = pack.dependency_fingerprint.clone();
        cache_entry.ttl_seconds = Some(pack.ttl_seconds);
        self.redis
            .put(&pack_key(&pack.cache_key), &cache_entry)
            .map_err(|e| e.to_string())?;

        Ok(context_pack_response(&pack, "miss"))
    }

    pub(super) fn tool_short_invalidate(&mut self, args: &Value) -> Result<Value, String> {
        let pattern = arg_str(args, "pattern")?;
        let keys = self.redis.scan_keys(&pattern).map_err(|e| e.to_string())?;
        let mut removed = Vec::with_capacity(keys.len());
        for key in keys {
            if self.redis.delete(&key).map_err(|e| e.to_string())? {
                removed.push(key);
            }
        }
        Ok(json!({
            "pattern": pattern,
            "removed_count": removed.len(),
            "removed_keys": removed,
        }))
    }
}

fn context_pack_response(pack: &ContextPack, cache_status: &str) -> Value {
    json!({
        "cache_status": cache_status,
        "cache_key": pack.cache_key,
        "estimated_tokens": pack.estimated_tokens,
        "dependency_fingerprint": pack.dependency_fingerprint,
        "chunks": pack.chunks.iter().map(|c| json!({
            "path": c.path,
            "revision": c.revision,
            "content_sha256": c.content_sha256,
            "summary": c.summary,
            "excerpt": c.excerpt,
            "token_estimate": c.token_estimate,
        })).collect::<Vec<_>>(),
    })
}
