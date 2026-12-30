//! Tool descriptions returned by `tools/list`.
use serde_json::{json, Value};

impl crate::McpHandler {
    pub(crate) fn tool_defs(&self) -> Vec<Value> {
        vec![
            json!({
                "name": "memory_initialize",
                "description": "Returns the confined persistent-memory root and deterministic service capabilities without creating speculative memory.",
                "inputSchema": {"type": "object", "properties": {}}
            }),
            json!({
                "name": "memory_list",
                "description": "List direct children of a namespace and return its INDEX aggregate without writing it. The reserved unit namespace is never listed.",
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
                "description": "Read a namespace's stored INDEX aggregate without computing it again.",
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
                "description": "Ranked search over record paths, summaries, tags and content. Path and project names match. Use namespace_filter to scope to a project.",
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
                "description": "Builds a ranked, deduplicated, token-budgeted context pack of full records for a query.",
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
                "description": "Reads a memory record by canonical path. Supports metadata-only and summary-only modes to avoid returning full content by default.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "metadata_only": {"type": "boolean", "default": false},
                        "summary_only": {"type": "boolean", "default": false},
                        "max_bytes": {"type": "integer"},
                        "max_tokens": {"type": "integer"},
                        "cursor": {"type": "integer", "default": 0},
                        "expected_revision": {"type": "integer"}
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "memory_write",
                "description": "Creates a new memory record at the given canonical path. Fails if the record already exists (use memory_update to mutate). Content is capped at 500 tokens.",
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
                "description": "Appends text to an existing record's content under optimistic concurrency. On revision conflict returns the current revision and hash instead of overwriting.",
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
                "description": "Replaces an existing record's content under optimistic concurrency. On revision conflict returns the current revision and hash instead of overwriting. type/status/date convert or update task records.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "expected_revision": {"type": "integer"},
                        "content": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "agent": {"type": "string"},
                        "type": {"type": "string", "enum": ["memory", "task"]},
                        "status": {"type": "string", "enum": ["open", "done", "cancelled"]},
                        "date": {"type": "string", "description": "YYYY-MM-DD due or review date"}
                    },
                    "required": ["path", "expected_revision", "content", "agent"]
                }
            }),
            json!({
                "name": "memory_move",
                "description": "Moves a record from one canonical path to another. Fails if the source is missing or the destination already exists.",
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
                "description": "Moves a record to trash/ inside the memory root, preserving its namespace path so it can be restored.",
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
                "description": "Moves a trashed record back to its original canonical path.",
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
                "description": "Permanently deletes a trashed record. Only records already under trash/ may be purged. Requires confirm=true; this cannot be undone.",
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
                "description": "Removes only confirmed index-only empty namespaces. Never follows symlinks or enters internal, trash, or unit. Rebuilds all indexes after pruning.",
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
                "description": "Walks a namespace checking directory/file naming rules and record parseability. Never mutates. Returns a list of violations (empty means valid).",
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
                "description": "Transactional em-dash normalization of explicitly supplied memory namespaces.",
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
                "description": "Rebuilds INDEX aggregates for a namespace and its ancestors, and rebuilds the persistent search index under internal/search.",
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
                "description": "Reports recursive record count, byte count, and token estimate for a namespace (read-only).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace": {"type": "string", "default": ""}
                    },
                    "required": []
                }
            }),
            json!({
                "name": "memory_history",
                "description": "Returns the real audit-journal history for a path (timestamp/operation/agent/old-and-new revision/hash/result), oldest first. An empty list means no journaled mutation exists for that path, not that history was omitted.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"}
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "memory_leak_audit",
                "description": "Scans known risk directories (home, XDG cache/data, /tmp, /var/tmp, /var/cache, /var/lib, or an explicit list) for files matching this project's memory-record content markers that live outside the memory root. Returns any hits found; an empty list is a real negative result, never fabricated.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scan_dirs": {"type": "array", "items": {"type": "string"}, "description": "Override the default risk-directory list"},
                        "max_depth": {"type": "integer", "default": 6}
                    },
                    "required": []
                }
            }),
            json!({
                "name": "memory_task_cleanup",
                "description": "Trashes expired task records: done/cancelled 7 days after last write, open 14 days past DATE.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "dry_run": {"type": "boolean", "default": false}
                    },
                    "required": []
                }
            }),
            json!({
                "name": "memory_changes",
                "description": "Lists records written since a date, newest first. Deleted records are not listed.",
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
                "description": "Finds pairs of records that share most of their words, most similar first. Use it before a cleanup.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "namespace_filter": {"type": "string"},
                        "threshold": {"type": "number", "default": 0.8, "minimum": 0.5, "maximum": 1.0},
                        "max_results": {"type": "integer", "default": 20}
                    }
                }
            }),
        ]
    }
}
