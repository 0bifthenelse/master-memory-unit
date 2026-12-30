//! Tool descriptions returned by `tools/list`.
use serde_json::{json, Value};

/// Left out of `tools/list` with `MMU_TOOLS=daily`.
pub(crate) const MAINTENANCE_TOOLS: &[&str] = &[
    "memory_initialize",
    "memory_get_index",
    "memory_purge",
    "memory_prune_empty",
    "memory_validate",
    "memory_normalize",
    "memory_reindex",
    "memory_stats",
    "memory_history",
    "memory_leak_audit",
    "memory_task_cleanup",
];

impl crate::McpHandler {
    pub(crate) fn tool_defs(&self) -> Vec<Value> {
        vec![
            json!({
                "name": "memory_initialize",
                "description": "Returns the memory root and the server version. No other call needs it.",
                "inputSchema": {"type": "object", "properties": {}}
            }),
            json!({
                "name": "memory_list",
                "description": "Lists the direct children of a namespace.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace": {"type": "string", "description": "Canonical relative namespace, empty string for root"}
                    },
                    "required": ["namespace"]
                }
            }),
            json!({
                "name": "memory_get_index",
                "description": "Same as memory_list.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace": {"type": "string"}
                    },
                    "required": ["namespace"]
                }
            }),
            json!({
                "name": "memory_search",
                "description": "Finds records by words in path, summary, tags and text, and returns matching lines. Other forms, typing errors and synonyms match. \"Quoted words\" must occur in a row.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "tag_filter": {"type": "string"},
                        "namespace_filter": {"type": "string"},
                        "include_content": {"type": "boolean", "default": false},
                        "max_results": {"type": "integer", "default": 10},
                        "cursor": {"type": "integer", "default": 0}
                    },
                    "required": ["query"]
                }
            }),
            json!({
                "name": "memory_context_pack",
                "description": "Returns the best records for a query within a token budget: the first two complete, the others as matching lines (partial).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "tag_filter": {"type": "string"},
                        "namespace_filter": {"type": "string"},
                        "max_tokens": {"type": "integer", "default": 2000},
                        "max_results": {"type": "integer", "default": 8}
                    },
                    "required": ["query"]
                }
            }),
            json!({
                "name": "memory_read",
                "description": "Reads one record, or several with paths.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "paths": {"type": "array", "items": {"type": "string"}, "description": "Up to 20 records in one call"},
                        "metadata_only": {"type": "boolean", "default": false},
                        "summary_only": {"type": "boolean", "default": false},
                        "max_bytes": {"type": "integer"},
                        "max_tokens": {"type": "integer"},
                        "cursor": {"type": "integer", "default": 0},
                        "expected_revision": {"type": "integer"}
                    },
                    "required": []
                }
            }),
            json!({
                "name": "memory_write",
                "description": "Creates a record of 500 tokens at most. Fails when the path exists: use memory_update.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "summary": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "content": {"type": "string"},
                        "agent": {"type": "string"},
                        "type": {"type": "string", "enum": ["memory", "task"], "default": "memory"},
                        "status": {"type": "string", "enum": ["open", "done", "cancelled"]},
                        "date": {"type": "string", "description": "YYYY-MM-DD due or review date"}
                    },
                    "required": ["path", "summary", "content", "agent"]
                }
            }),
            json!({
                "name": "memory_append",
                "description": "Adds text to a record. Fails when expected_revision is not current.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "expected_revision": {"type": "integer"},
                        "text": {"type": "string"},
                        "agent": {"type": "string"}
                    },
                    "required": ["path", "expected_revision", "text", "agent"]
                }
            }),
            json!({
                "name": "memory_update",
                "description": "Changes a record: content replaces the text, old_text and new_text replace one passage. summary, tags, type, status and date also work alone. Fails when expected_revision is not current.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "expected_revision": {"type": "integer"},
                        "content": {"type": "string"},
                        "old_text": {"type": "string", "description": "Must occur exactly once"},
                        "new_text": {"type": "string", "description": "Empty deletes old_text"},
                        "summary": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "agent": {"type": "string"},
                        "type": {"type": "string", "enum": ["memory", "task"]},
                        "status": {"type": "string", "enum": ["open", "done", "cancelled"]},
                        "date": {"type": "string", "description": "YYYY-MM-DD due or review date"}
                    },
                    "required": ["path", "expected_revision", "agent"]
                }
            }),
            json!({
                "name": "memory_move",
                "description": "Moves a record to a free path.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "from_path": {"type": "string"},
                        "to_path": {"type": "string"}
                    },
                    "required": ["from_path", "to_path"]
                }
            }),
            json!({
                "name": "memory_delete",
                "description": "Moves a record to the trash.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"}
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "memory_restore",
                "description": "Returns a record from the trash to its old path.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Original path (not the trash path)"}
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "memory_purge",
                "description": "Deletes a trashed record permanently. Needs confirm=true.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "trashed_path": {"type": "string", "description": "Path beneath trash/, e.g. trash/a/RECORD"},
                        "confirm": {"type": "boolean", "default": false}
                    },
                    "required": ["trashed_path", "confirm"]
                }
            }),
            json!({
                "name": "memory_prune_empty",
                "description": "Removes empty namespaces and rebuilds the search index. Needs confirm=true.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace": {"type": "string", "default": ""},
                        "confirm": {"type": "boolean", "default": false}
                    },
                    "required": ["confirm"]
                }
            }),
            json!({
                "name": "memory_validate",
                "description": "Reports wrong names and damaged records. Changes nothing.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace": {"type": "string"}
                    },
                    "required": ["namespace"]
                }
            }),
            json!({
                "name": "memory_normalize",
                "description": "Replaces em dashes in old records, in a transaction that can be recovered.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["dry_run", "apply", "recover"]},
                        "namespaces": {"type": "array", "items": {"type": "string"}},
                        "expected_manifest_sha256": {"type": "string"},
                        "transaction_id": {"type": "string"},
                        "agent": {"type": "string"}
                    },
                    "required": ["action"],
                    "additionalProperties": false
                }
            }),
            json!({
                "name": "memory_reindex",
                "description": "Rebuilds the search index from the record files.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace": {"type": "string"}
                    },
                    "required": ["namespace"]
                }
            }),
            json!({
                "name": "memory_stats",
                "description": "Counts records, bytes and tokens below a namespace.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace": {"type": "string", "default": ""}
                    }
                }
            }),
            json!({
                "name": "memory_history",
                "description": "Lists the newest journaled changes of a record, oldest first.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "max_results": {"type": "integer", "default": 50}
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "memory_leak_audit",
                "description": "Finds record files outside the memory root.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scan_dirs": {"type": "array", "items": {"type": "string"}, "description": "Default: home, cache and temporary folders"},
                        "max_depth": {"type": "integer", "default": 6}
                    }
                }
            }),
            json!({
                "name": "memory_task_cleanup",
                "description": "Moves expired tasks to the trash: closed for 7 days, or open 14 days after their date.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "dry_run": {"type": "boolean", "default": false}
                    }
                }
            }),
            json!({
                "name": "memory_changes",
                "description": "Lists records written since a date, newest first, without deleted ones.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "since": {"type": "string", "description": "YYYY-MM-DD (midnight UTC) or RFC 3339"},
                        "namespace_filter": {"type": "string"},
                        "max_results": {"type": "integer", "default": 50}
                    },
                    "required": ["since"]
                }
            }),
            json!({
                "name": "memory_agenda",
                "description": "Lists open tasks that are overdue or due in the next days, oldest date first.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace_filter": {"type": "string"},
                        "days": {"type": "integer", "default": 14, "minimum": 0, "maximum": 366}
                    }
                }
            }),
            json!({
                "name": "memory_duplicates",
                "description": "Finds pairs of records that share most of their words.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace_filter": {"type": "string"},
                        "threshold": {"type": "number", "default": 0.8, "minimum": 0.5, "maximum": 1.0},
                        "max_results": {"type": "integer", "default": 20}
                    }
                }
            }),
            json!({
                "name": "memory_graph",
                "description": "Shows how records are tied: which names which, and which share rare words. For a query, one record, a folder or the whole store. picture draws it in ASCII for people.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "path": {"type": "string"},
                        "namespace_filter": {"type": "string"},
                        "picture": {"type": "boolean", "default": false},
                        "width": {"type": "integer", "default": 80, "minimum": 28, "maximum": 200},
                        "max_results": {"type": "integer", "default": 24, "minimum": 2, "maximum": 60}
                    }
                }
            }),
        ]
    }
}
