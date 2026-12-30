use mmu_core::{short_key, ShortEntry, ShortEntryType};
use serde_json::{json, Value};

use crate::{arg_str, ShortMcpHandler};

impl ShortMcpHandler {
    pub(super) fn tool_short_put(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let key = arg_str(args, "key")?;
        let content = arg_str(args, "content")?;
        let agent = arg_str(args, "agent")?;
        let ttl_seconds = args.get("ttl_seconds").and_then(Value::as_u64);

        let mut entry = ShortEntry::new(ShortEntryType::Short, key.clone(), agent, content);
        entry.ttl_seconds = ttl_seconds;

        let redis_key = short_key(&namespace, &key);
        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "redis_key": redis_key,
            "token_estimate": entry.token_estimate,
            "bytes": entry.bytes,
            "ttl_seconds": entry.ttl_seconds,
            "action": "put",
        }))
    }

    pub(super) fn tool_short_get(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let key = arg_str(args, "key")?;
        let redis_key = short_key(&namespace, &key);

        let mut entry = self
            .redis
            .get(&redis_key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no short-term entry at '{redis_key}'"))?;

        entry.touch_access();
        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "redis_key": redis_key,
            "content": entry.content,
            "agent": entry.agent,
            "created_at": entry.created_at,
            "last_access": entry.last_access,
            "token_estimate": entry.token_estimate,
            "bytes": entry.bytes,
            "ttl_seconds": entry.ttl_seconds,
        }))
    }

    pub(super) fn tool_short_delete(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let key = arg_str(args, "key")?;
        let redis_key = short_key(&namespace, &key);

        let removed = self.redis.delete(&redis_key).map_err(|e| e.to_string())?;
        Ok(json!({
            "redis_key": redis_key,
            "removed": removed,
            "action": "deleted",
        }))
    }

    pub(super) fn tool_short_touch(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let key = arg_str(args, "key")?;
        let redis_key = short_key(&namespace, &key);

        let mut entry = self
            .redis
            .get(&redis_key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no short-term entry at '{redis_key}'"))?;

        entry.touch_access();
        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "redis_key": redis_key,
            "last_access": entry.last_access,
            "action": "touched",
        }))
    }

    pub(super) fn tool_short_list(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let pattern = short_key(&namespace, "*");

        let keys = self.redis.scan_keys(&pattern).map_err(|e| e.to_string())?;
        let mut entries = Vec::with_capacity(keys.len());
        for key in &keys {
            if let Some(entry) = self.redis.get(key).map_err(|e| e.to_string())? {
                entries.push(json!({
                    "redis_key": key,
                    "created_at": entry.created_at,
                    "last_access": entry.last_access,
                    "agent": entry.agent,
                    "token_estimate": entry.token_estimate,
                    "bytes": entry.bytes,
                    "ttl_seconds": entry.ttl_seconds,
                }));
            }
        }

        Ok(json!({
            "namespace": namespace,
            "count": entries.len(),
            "entries": entries,
        }))
    }

    pub(super) fn tool_short_stats(&mut self) -> Result<Value, String> {
        let stats = self.redis.memory_stats().map_err(|e| e.to_string())?;
        let all_keys = self
            .redis
            .scan_keys("MMU:V1:*")
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "used_memory_bytes": stats.used_memory_bytes,
            "maxmemory_bytes": stats.maxmemory_bytes,
            "maxmemory_policy": stats.maxmemory_policy,
            "evicted_keys": stats.evicted_keys,
            "connected_clients": stats.connected_clients,
            "key_count": all_keys.len(),
            "deferred": ["hit_rate", "miss_rate", "context_reuse_rate", "estimated_tokens_avoided"],
        }))
    }

    pub(super) fn tool_short_append(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let key = arg_str(args, "key")?;
        let text = arg_str(args, "text")?;
        let redis_key = short_key(&namespace, &key);

        let mut entry = self
            .redis
            .get(&redis_key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no short-term entry at '{redis_key}'"))?;

        entry.content.push_str(&text);
        entry.bytes = entry.content.len() as u64;
        entry.token_estimate = entry.bytes.div_ceil(4);
        entry.touch_access();

        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "redis_key": redis_key,
            "bytes": entry.bytes,
            "token_estimate": entry.token_estimate,
            "action": "appended",
        }))
    }

    pub(super) fn tool_short_cleanup(&mut self, args: &Value) -> Result<Value, String> {
        let namespace_pattern = arg_str(args, "namespace_pattern")?;
        let keep_count = args
            .get("keep_count")
            .and_then(Value::as_u64)
            .ok_or("missing required argument 'keep_count'")? as usize;

        let pattern = if namespace_pattern == "*" {
            "MMU:V1:SHORT:*".to_string()
        } else {
            short_key(&namespace_pattern, "*")
        };

        let removed = self
            .redis
            .cleanup_oldest_first(&pattern, keep_count)
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "mode": "oldest_first",
            "namespace_pattern": namespace_pattern,
            "keep_count": keep_count,
            "removed_count": removed.len(),
            "removed_keys": removed,
        }))
    }

    pub(super) fn tool_short_search(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let query = arg_str(args, "query")?;
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(10) as usize;

        let query_tokens = mmu_core::search::tokenize(&query);
        let pattern = short_key(&namespace, "*");
        let keys = self.redis.scan_keys(&pattern).map_err(|e| e.to_string())?;

        let mut scored: Vec<(String, u32, String)> = Vec::new();
        for key in keys {
            if let Some(entry) = self.redis.get(&key).map_err(|e| e.to_string())? {
                let content_tokens = mmu_core::search::tokenize(&entry.content);
                let score = query_tokens
                    .iter()
                    .filter(|qt| content_tokens.contains(qt))
                    .count() as u32;
                if score > 0 {
                    scored.push((key, score, entry.content));
                }
            }
        }
        scored.sort_by_key(|hit| std::cmp::Reverse(hit.1));
        scored.truncate(max_results);

        Ok(json!({
            "namespace": namespace,
            "hits": scored.iter().map(|(key, score, content)| json!({
                "redis_key": key,
                "score": score,
                "excerpt": content.chars().take(160).collect::<String>(),
            })).collect::<Vec<_>>(),
        }))
    }
}
