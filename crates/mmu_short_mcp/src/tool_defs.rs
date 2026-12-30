use serde_json::{json, Value};

pub(super) fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "short_put",
            "description": "Stores a short-term cache entry under the versioned MMU:V1:SHORT:<namespace>:<key> key. Not authoritative memory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"},
                    "key": {"type": "string"},
                    "content": {"type": "string"},
                    "agent": {"type": "string"},
                    "ttl_seconds": {"type": "integer"}
                },
                "required": ["namespace", "key", "content", "agent"]
            }
        }),
        json!({
            "name": "short_get",
            "description": "Reads a short-term cache entry and updates its last-access timestamp.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"},
                    "key": {"type": "string"}
                },
                "required": ["namespace", "key"]
            }
        }),
        json!({
            "name": "short_delete",
            "description": "Deletes a short-term cache entry.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"},
                    "key": {"type": "string"}
                },
                "required": ["namespace", "key"]
            }
        }),
        json!({
            "name": "short_touch",
            "description": "Updates an entry's last-access timestamp without changing its content.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"},
                    "key": {"type": "string"}
                },
                "required": ["namespace", "key"]
            }
        }),
        json!({
            "name": "short_list",
            "description": "Lists short-term cache keys under a namespace with compact metadata only, not full content.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"}
                },
                "required": ["namespace"]
            }
        }),
        json!({
            "name": "short_stats",
            "description": "Reports measurable Redis memory/eviction stats (used memory, maxmemory, policy, evicted keys, connected clients, key count). Hit/miss/reuse rates are not yet tracked and are omitted rather than fabricated.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "short_append",
            "description": "Appends text to an existing short-term entry's content and updates its last-access timestamp.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"},
                    "key": {"type": "string"},
                    "text": {"type": "string"}
                },
                "required": ["namespace", "key", "text"]
            }
        }),
        json!({
            "name": "short_cleanup",
            "description": "Explicit cleanup of short-term entries. Mode 'oldest_first' keeps only keep_count newest entries under namespace_pattern (sorted by CREATED_AT); TTL expiry is already handled by Redis automatically and is not part of this tool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace_pattern": {"type": "string", "description": "e.g. 'blockchain' for all keys under that namespace, or '*' for all namespaces"},
                    "keep_count": {"type": "integer"}
                },
                "required": ["namespace_pattern", "keep_count"]
            }
        }),
        json!({
            "name": "short_promote",
            "description": "Explicitly promotes a short-term entry into authoritative persistent memory at the given canonical path. Short-term entries are never auto-promoted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"},
                    "key": {"type": "string"},
                    "persistent_path": {"type": "string"},
                    "summary": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["namespace", "key", "persistent_path", "summary"]
            }
        }),
        json!({
            "name": "short_search",
            "description": "Lexical search over cached short-term entry content under a namespace. Ranked by match count.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace": {"type": "string"},
                    "query": {"type": "string"},
                    "max_results": {"type": "integer", "default": 10}
                },
                "required": ["namespace", "query"]
            }
        }),
        json!({
            "name": "short_context_get",
            "description": "Looks up a cached context pack by its cache key (MMU:V1:PACK:<key>). Returns not-found rather than fabricating a pack.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cache_key": {"type": "string"}
                },
                "required": ["cache_key"]
            }
        }),
        json!({
            "name": "short_context_put",
            "description": "Stores an opaque cached blob under a context-pack cache key with an optional TTL.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cache_key": {"type": "string"},
                    "content": {"type": "string"},
                    "agent": {"type": "string"},
                    "ttl_seconds": {"type": "integer"}
                },
                "required": ["cache_key", "content", "agent"]
            }
        }),
        json!({
            "name": "short_context_build",
            "description": "Implements the CACHE FLOW: computes a cache key for the query/filters, returns a cached pack on hit (validated fresh against current persistent revisions), otherwise builds a fresh ranked/deduplicated/token-budgeted pack from persistent memory and caches it before returning.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "tag_filter": {"type": "string"},
                    "namespace_filter": {"type": "string"},
                    "max_tokens": {"type": "integer", "default": 500},
                    "max_results": {"type": "integer", "default": 10}
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "short_invalidate",
            "description": "Explicitly deletes cached context-pack entries matching a key or SCAN pattern (e.g. an exact 'MMU:V1:PACK:<key>' or a wildcard pattern). Automatic staleness-triggered invalidation is not yet implemented.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"}
                },
                "required": ["pattern"]
            }
        }),
        json!({
            "name": "short_lock",
            "description": "Reserves a resource between agents with a lifetime. The holder renews it by calling again, and another agent is refused while the reservation is active.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "resource": {"type": "string"},
                    "agent": {"type": "string"},
                    "ttl_seconds": {"type": "integer", "minimum": 1, "maximum": 3600, "default": 900},
                    "note": {"type": "string"}
                },
                "required": ["resource", "agent"]
            }
        }),
        json!({
            "name": "short_unlock",
            "description": "Releases a reservation held by this agent. Only the holder can release it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "resource": {"type": "string"},
                    "agent": {"type": "string"}
                },
                "required": ["resource", "agent"]
            }
        }),
    ]
}
