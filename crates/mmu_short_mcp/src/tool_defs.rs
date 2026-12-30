use serde_json::{json, Value};

/// Left out of `tools/list` with `MMU_TOOLS=daily`.
pub(super) const MAINTENANCE_TOOLS: &[&str] = &["short_touch", "short_stats"];

pub(super) fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "short_put",
            "description": "Stores a short-term entry.",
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
            "description": "Reads an entry and renews its lifetime.",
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
            "description": "Deletes an entry.",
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
            "description": "Updates the access time of an entry.",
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
            "description": "Lists the entries of a namespace without their text.",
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
            "description": "Reports memory use, limit and key count of Redis.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "short_append",
            "description": "Adds text to an entry.",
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
            "description": "Keeps the newest keep_count entries of a namespace and deletes the others.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "namespace_pattern": {"type": "string", "description": "A namespace, or * for all"},
                    "keep_count": {"type": "integer"}
                },
                "required": ["namespace_pattern", "keep_count"]
            }
        }),
        json!({
            "name": "short_promote",
            "description": "Copies an entry to a lasting record.",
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
            "description": "Finds entries of a namespace by words in their text.",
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
            "name": "short_lock",
            "description": "Reserves a resource for one agent for a limited time. Call it again to renew. Refused while another agent holds it.",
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
            "description": "Releases a reservation. Only the holder can.",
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
