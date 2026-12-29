use mmu_core::{
    build_context_pack, normalize_human_readable, normalize_record_input, normalize_tags,
    regenerate_index, resolve_input_path, update_index_for_record, ActivityEventType,
    ActivityPublisher, ActivityScope, IndexFile, MemoryRecord, MemoryStore, NormalizedRecordInput,
    OpIdGen, PathPolicy, SearchIndex, SearchSnapshot, DEFAULT_MEMORY_ROOT,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{btree_map::Entry, BTreeMap};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(test)]
static CANONICAL_SEARCH_TREE_WALKS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
fn register_search_tree_walk_root(root: &Path) {
    CANONICAL_SEARCH_TREE_WALKS
        .lock()
        .unwrap()
        .insert(root.to_path_buf(), 0);
}
#[cfg(test)]
fn unregister_search_tree_walk_root(root: &Path) {
    CANONICAL_SEARCH_TREE_WALKS.lock().unwrap().remove(root);
}
#[cfg(test)]
fn search_tree_walk_count(root: &Path) -> usize {
    CANONICAL_SEARCH_TREE_WALKS
        .lock()
        .unwrap()
        .get(root)
        .copied()
        .unwrap_or(0)
}
const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "master-memory-unit";
const SERVER_VERSION: &str = "0.1.0";

#[derive(Debug, Clone, PartialEq, Eq)]
struct LastRead {
    path: String,
    timestamp: String,
    request_sequence: u64,
    source: String,
}

#[derive(Default)]
struct LastReadTracker {
    next_request_sequence: u64,
    latest: Option<LastRead>,
}

impl LastReadTracker {
    fn begin_request(&mut self) -> u64 {
        self.next_request_sequence = self.next_request_sequence.saturating_add(1);
        self.next_request_sequence
    }

    fn complete(&mut self, request_sequence: u64, path: &str, timestamp: &str) {
        if self
            .latest
            .as_ref()
            .is_some_and(|latest| latest.request_sequence >= request_sequence)
        {
            return;
        }
        self.latest = Some(LastRead {
            path: path.to_string(),
            timestamp: timestamp.to_string(),
            request_sequence,
            source: "agent:mcp".to_string(),
        });
    }

    fn as_json(&self) -> Value {
        match &self.latest {
            Some(latest) => json!({
                "path": latest.path,
                "timestamp": latest.timestamp,
                "request_sequence": latest.request_sequence,
                "source": latest.source,
            }),
            None => Value::Null,
        }
    }
}

fn normalization_json(normalized: &NormalizedRecordInput) -> Value {
    json!({
        "changed": normalized.changed,
        "literal_u2014_count": normalized.literal_u2014_count,
        "em_dash_entity_count": normalized.em_dash_entity_count,
        "protected_token_count": normalized.protected_token_count,
    })
}

#[derive(Default)]
struct SearchState {
    index: Option<Arc<SearchIndex>>,
    generation: u64,
    source: Option<&'static str>,
}

pub struct McpHandler {
    store: MemoryStore,
    policy: PathPolicy,
    publisher: ActivityPublisher,
    op_gen: OpIdGen,
    last_read: LastReadTracker,
    search_state: Mutex<SearchState>,
    /// Serializes the scan-and-publish phase.  Readers use the immutable
    /// process-local snapshot without taking this lock.
    search_rebuild_lock: Mutex<()>,
}
const ABANDONED_LOCK_MAX_AGE_SECONDS: u64 = 300;

struct RevisionedWrite {
    path: String,
    expected_revision: u32,
    new_content: String,
    normalized: NormalizedRecordInput,
    agent: String,
    action: &'static str,
    replacement_tags: Option<String>,
    task: Option<mmu_core::persistent::TaskUpdate>,
}

/// Search-visible paths: first component is not internal, trash or unit.
fn search_visible(path: &str) -> bool {
    !matches!(
        path.split('/').next().unwrap_or_default(),
        "internal" | "trash" | "unit"
    )
}

const TASK_CLEANUP_STAMP: &str = "TASK_CLEANUP_LAST";
const TASK_CLEANUP_INTERVAL_SECONDS: i64 = 24 * 3600;

impl McpHandler {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, mmu_core::StoreError> {
        let root = root.into();
        let policy = PathPolicy::new(&root);
        let store = MemoryStore::open(&root)?;
        let publisher = ActivityPublisher::new(&store);
        Ok(McpHandler {
            store,
            policy,
            publisher,
            op_gen: OpIdGen::new(),
            last_read: LastReadTracker::default(),
            search_state: Mutex::new(SearchState::default()),
            search_rebuild_lock: Mutex::new(()),
        })
    }

    fn wait_for_clean_search(&self) -> Result<(), String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while self
            .store
            .search_dirty_token_count()
            .map_err(|error| error.to_string())?
            != 0
        {
            if std::time::Instant::now() >= deadline {
                return Err("SEARCH_INDEX_BUSY".to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(())
    }

    fn publish_search_state(&self, index: Arc<SearchIndex>, generation: u64, source: &'static str) {
        let mut state = self.search_state.lock().expect("search state poisoned");
        state.index = Some(index);
        state.generation = generation;
        state.source = Some(source);
    }

    fn fresh_search_state(&self) -> Result<(Arc<SearchIndex>, &'static str, u64), String> {
        self.wait_for_clean_search()?;
        let generation = self
            .store
            .search_generation()
            .map_err(|error| error.to_string())?;
        {
            let state = self.search_state.lock().expect("search state poisoned");
            if state.generation == generation {
                if let Some(index) = state.index.clone() {
                    return Ok((index, "memory", generation));
                }
            }
        }

        let _rebuild_guard = self
            .search_rebuild_lock
            .lock()
            .expect("search rebuild lock poisoned");

        // Another caller may have published while this caller waited.
        self.wait_for_clean_search()?;
        for _attempt in 0..3 {
            let generation = self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?;
            {
                let state = self.search_state.lock().expect("search state poisoned");
                if state.generation == generation {
                    if let Some(index) = state.index.clone() {
                        return Ok((index, "memory", generation));
                    }
                }
            }
            let search_dir = self.store.root().join("internal").join("search");
            if let Ok(snapshot) = SearchSnapshot::load(&search_dir) {
                if snapshot.generation == generation {
                    let index = Arc::new(snapshot.index);
                    self.publish_search_state(index.clone(), generation, "persisted");
                    return Ok((index, "persisted", generation));
                }
            }
            #[cfg(test)]
            if let Some(count) = CANONICAL_SEARCH_TREE_WALKS
                .lock()
                .unwrap()
                .get_mut(self.store.root())
            {
                *count += 1;
            }
            let index = SearchIndex::build_from_store_with_policy(&self.store, &self.policy)
                .map_err(|error| error.to_string())?;
            let after = self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?;
            if after != generation {
                continue;
            }
            if self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?
                != generation
            {
                continue;
            }
            fs::create_dir_all(&search_dir).map_err(|error| error.to_string())?;
            SearchSnapshot::new(generation, index.clone())
                .save(&search_dir)
                .map_err(|error| error.to_string())?;
            let index = Arc::new(index);
            self.publish_search_state(index.clone(), generation, "rebuilt");
            return Ok((index, "rebuilt", generation));
        }
        Err("SEARCH_INDEX_BUSY".to_string())
    }
    /// Applies a known mutation to the published search index instead of
    /// discarding it. `expected_bumps` is how many times the store generation
    /// advanced for this mutation; any other observed advance means another
    /// writer interleaved, so the published state is dropped.
    fn apply_search_delta(
        &self,
        g_before: u64,
        expected_bumps: u64,
        changes: Vec<(String, Option<MemoryRecord>)>,
    ) {
        let _rebuild_guard = self
            .search_rebuild_lock
            .lock()
            .expect("search rebuild lock poisoned");
        let g_after = self.store.search_generation().ok();
        let mut state = self.search_state.lock().expect("search state poisoned");
        let current = match (&state.index, g_after) {
            (Some(index), Some(after))
                if state.generation == g_before && after == g_before + expected_bumps =>
            {
                Some((index.clone(), after))
            }
            _ => None,
        };
        let Some((index, after)) = current else {
            state.index = None;
            state.source = None;
            return;
        };
        let mut next = (*index).clone();
        for (path, record) in changes.into_iter().filter(|(path, _)| search_visible(path)) {
            match record {
                Some(record) => next.upsert_record(&path, &record),
                None => next.remove_path(&path),
            }
        }
        let search_dir = self.store.root().join("internal").join("search");
        if let Err(error) = fs::create_dir_all(&search_dir)
            .and_then(|()| SearchSnapshot::new(after, next.clone()).save(&search_dir))
        {
            eprintln!("[master-memory-unit] search snapshot save failed: {error}");
        }
        state.index = Some(Arc::new(next));
        state.generation = after;
        state.source = Some("memory");
    }

    fn search_generation_now(&self) -> u64 {
        self.store.search_generation().unwrap_or(u64::MAX)
    }

    /// Rejects paths that target the reserved `unit` namespace or any path
    /// beneath it. Uses string-based comparison so it works for paths that
    /// may not yet exist on disk (e.g., new write targets).
    fn check_not_reserved(&self, path: &str) -> Result<(), String> {
        let normalized = path.trim_matches('/');
        if normalized == "unit" || normalized.starts_with("unit/") {
            return Err(format!(
                "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace.",
                path
            ));
        }
        // Also check via canonical policy for already-existing paths
        let full_path = self.store.root().join(path);
        if full_path.exists() {
            if let Err(e) = self.policy.check_memory_path(&full_path) {
                return Err(format!(
                    "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace. {}",
                    path, e
                ));
            }
        }
        Ok(())
    }

    /// Rejects namespaces that target the reserved directory. Uses string
    /// comparison for nonexistent paths.
    fn check_namespace_not_reserved(&self, namespace: &str) -> Result<(), String> {
        let normalized = namespace.trim_matches('/');
        if normalized == "unit" || normalized.starts_with("unit/") {
            return Err(format!(
                "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace.",
                namespace
            ));
        }
        if !normalized.is_empty() {
            let full_path = self.store.root().join(normalized);
            if full_path.exists() {
                if let Err(e) = self.policy.check_memory_path(&full_path) {
                    return Err(format!(
                        "RESERVED_PATH: path '{}' targets the reserved 'unit' namespace. {}",
                        namespace, e
                    ));
                }
            }
        }
        Ok(())
    }

    fn tool_defs(&self) -> Vec<Value> {
        vec![
            json!({
                "name": "memory_initialize",
                "description": "Returns the confined persistent-memory root and deterministic service capabilities without creating speculative memory.",
                "inputSchema": {"type": "object", "properties": {}}
            }),
            json!({
                "name": "memory_list",
                "description": "List direct children of a namespace, regenerating and returning its INDEX aggregate. The reserved unit namespace is never listed.",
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
                "description": "Read a namespace's current INDEX aggregate without regenerating it.",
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
        ]
    }

    pub fn handle_request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION}
            })),
            "tools/list" => Ok(json!({"tools": self.tool_defs()})),
            "tools/call" => self.handle_tool_call(params),
            _ => Err((-32601, format!("method not found: {method}"))),
        }
    }

    fn handle_tool_call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| (-32602, "missing tool name".to_string()))?;
        let empty = json!({});
        let raw_args = params.get("arguments").unwrap_or(&empty);
        let canonical_args = match canonicalize_path_args(name, raw_args) {
            Ok(args) => args,
            Err(message) => {
                return Ok(json!({
                    "content": [{"type": "text", "text": message}],
                    "isError": true
                }))
            }
        };
        let args = &canonical_args;
        if name != "memory_task_cleanup" {
            self.run_periodic_task_cleanup();
        }
        let request_sequence = self.last_read.begin_request();
        let start_paths = activity_for_start(name, args);
        let _scopes: Vec<ActivityScope> = start_paths
            .iter()
            .map(|(event_type, path)| {
                ActivityScope::begin(&self.publisher, &self.op_gen, *event_type, path)
            })
            .collect();

        let result = match name {
            "memory_initialize" => self.tool_memory_initialize(),
            "memory_list" => self.tool_memory_list(args),
            "memory_get_index" => self.tool_memory_get_index(args),
            "memory_search" => self.tool_memory_search(args),
            "memory_context_pack" => self.tool_memory_context_pack(args),
            "memory_read" => self.tool_memory_read(args),
            "memory_write" => self.tool_memory_write(args),
            "memory_append" => self.tool_memory_append(args),
            "memory_update" => self.tool_memory_update(args),
            "memory_move" => self.tool_memory_move(args),
            "memory_delete" => self.tool_memory_delete(args),
            "memory_restore" => self.tool_memory_restore(args),
            "memory_purge" => self.tool_memory_purge(args),
            "memory_prune_empty" => self.tool_memory_prune_empty(args),
            "memory_validate" => self.tool_memory_validate(args),
            "memory_normalize" => self.tool_memory_normalize(args),
            "memory_reindex" => self.tool_memory_reindex(args),
            "memory_stats" => self.tool_memory_stats(args),
            "memory_history" => self.tool_memory_history(args),
            "memory_leak_audit" => self.tool_memory_leak_audit(args),
            "memory_task_cleanup" => self.tool_memory_task_cleanup(args),
            _ => return Err((-32602, format!("unknown tool: {name}"))),
        };

        match result {
            Ok(payload) => {
                if name == "memory_read" {
                    if let (Some(path), Some(timestamp)) = (
                        payload.get("path").and_then(Value::as_str),
                        payload.get("last_read").and_then(Value::as_str),
                    ) {
                        self.last_read.complete(request_sequence, path, timestamp);
                        eprintln!(
                            "[master-memory-unit] last read updated: path={path} sequence={request_sequence}"
                        );
                    }
                }
                self.publish_activity(name, args, &payload);
                Ok(json!({
                    "content": [{"type": "text", "text": payload.to_string()}],
                    "isError": false
                }))
            }
            Err(message) => Ok(json!({
                "content": [{"type": "text", "text": message}],
                "isError": true
            })),
        }
    }

    /// Publish activity events for a successful tool call. Errors are silently
    /// ignored so a missing/full activity socket never changes an MCP result.
    fn publish_activity(&self, name: &str, args: &Value, payload: &Value) {
        let events = activity_for_success(name, args, payload);
        for (event_type, path) in events {
            let _ = self.publisher.publish(event_type, &path);
        }
    }

    fn tool_memory_initialize(&self) -> Result<Value, String> {
        Ok(json!({
            "root": self.store.root().display().to_string(),
            "authoritative": true,
            "deterministic": true,
            "ai_used": false,
            "short_memory_endpoint": std::env::var("MMU_SHORT_REDIS_ADDR").unwrap_or_else(|_| "redis+unix:///run/mmu-stm/REDIS.SOCK".to_string()),
            "last_read": self.last_read.as_json(),
        }))
    }

    fn tool_memory_list(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let mut index =
            regenerate_index(&self.store, Path::new(&namespace)).map_err(|e| e.to_string())?;
        if namespace.is_empty() {
            index
                .entries
                .retain(|e| !mmu_core::default_skip_top_level_dirs().contains(&e.name.as_str()));
            index.direct_dir_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Dir))
                .count() as u64;
            index.direct_memory_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Memory))
                .count() as u64;
        }
        Ok(index_summary(&index))
    }

    fn tool_memory_get_index(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let dir = self
            .store
            .resolve_dir(Path::new(&namespace))
            .map_err(|e| e.to_string())?;
        let raw = std::fs::read_to_string(dir.join("INDEX"))
            .map_err(|_| format!("no INDEX at namespace '{namespace}'"))?;
        let index = IndexFile::parse(&raw).ok_or("malformed INDEX file")?;
        Ok(index_summary(&index))
    }

    fn tool_memory_search(&self, args: &Value) -> Result<Value, String> {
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

        let (index, index_source, index_generation) = self.fresh_search_state()?;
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

    fn tool_memory_context_pack(&self, args: &Value) -> Result<Value, String> {
        let query = arg_str(args, "query")?;
        let tag_filter = args.get("tag_filter").and_then(Value::as_str);
        let namespace_filter = args.get("namespace_filter").and_then(Value::as_str);
        let max_tokens = args
            .get("max_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(2000);
        let max_results = args.get("max_results").and_then(Value::as_u64).unwrap_or(8) as usize;

        let (index, index_source, index_generation) = self.fresh_search_state()?;
        let pack = build_context_pack(
            &index,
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

    fn tool_memory_read(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let metadata_only = args
            .get("metadata_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let summary_only = args
            .get("summary_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_bytes = args
            .get("max_bytes")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        let max_tokens = args
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        let cursor = args.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize;
        let expected_revision = args
            .get("expected_revision")
            .and_then(Value::as_u64)
            .map(|n| n as u32);

        let record = self
            .store
            .read_record_with_touch(Path::new(&path), "agent:mcp", expected_revision)
            .map_err(|e| e.to_string())?;

        let mut base = json!({
            "path": record.path,
            "revision": record.revision,
            "summary": record.summary,
            "tags": record.tags.iter().map(|tag| tag.to_ascii_uppercase()).collect::<Vec<_>>(),
            "content_sha256": record.content_sha256,
            "content_bytes": record.content_bytes,
            "token_estimate": record.token_estimate,
            "last_read": record.last_read,
            "last_read_by": record.last_read_by,
            "last_write": record.last_write,
            "type": record.record_type,
        });
        if record.record_type == "TASK" {
            base["status"] = json!(record.status);
            base["date"] = json!(record.date);
        }

        if metadata_only {
            return Ok(base);
        }
        if summary_only {
            let mut obj = base.as_object().cloned().unwrap_or_default();
            obj.insert("mode".to_string(), json!("summary_only"));
            return Ok(Value::Object(obj));
        }

        let mut start = cursor.min(record.content.len());
        while start > 0 && !record.content.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = record.content.len();
        if let Some(limit) = max_bytes {
            end = (start + limit).min(end);
        }
        if let Some(limit) = max_tokens {
            end = end.min((start + limit.saturating_mul(4)).min(record.content.len()));
        }
        while end > start && !record.content.is_char_boundary(end) {
            end -= 1;
        }
        let content = record.content[start..end].to_string();
        let truncated = end < record.content.len();

        let mut obj = base.as_object().cloned().unwrap_or_default();
        obj.insert("content".to_string(), json!(content));
        obj.insert("cursor".to_string(), json!(start));
        obj.insert(
            "next_cursor".to_string(),
            json!(if truncated { end } else { 0 }),
        );
        obj.insert("truncated".to_string(), json!(truncated));
        Ok(Value::Object(obj))
    }

    fn tool_memory_write(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let summary = arg_str(args, "summary")?;
        let content = arg_str(args, "content")?;
        let agent = arg_str(args, "agent")?;
        let tags = args
            .get("tags")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let task = task_args(args)?;
        let (record_type, status, date) = match task {
            Some((kind, status, date)) if kind == "task" => {
                let (Some(status), Some(date)) = (status, date) else {
                    return Err(
                        "INVALID_TASK: status must be open|done|cancelled and date YYYY-MM-DD"
                            .to_string(),
                    );
                };
                let (status, date) = mmu_core::validate_task_fields(&status, &date)?;
                ("TASK", Some(status), Some(date))
            }
            Some((kind, status, date)) if kind.is_empty() || kind == "memory" => {
                if status.is_some() || date.is_some() {
                    return Err("INVALID_TASK: status/date only apply to type task".to_string());
                }
                ("MEMORY", None, None)
            }
            Some((kind, _, _)) => {
                return Err(format!(
                    "INVALID_TASK: unknown type '{kind}', expected memory|task"
                ))
            }
            None => ("MEMORY", None, None),
        };
        let normalized =
            normalize_record_input(&path, &summary, &content).map_err(|e| e.to_string())?;

        if self.store.read_record(Path::new(&path)).is_ok() {
            return Err(format!(
                "record already exists at '{path}', use memory_update"
            ));
        }

        let mut record = MemoryRecord::new(
            path.clone(),
            agent,
            normalized.summary.clone(),
            normalize_tags(&tags),
            normalized.content.clone(),
        );
        record.record_type = record_type.to_string();
        record.status = status;
        record.date = date;
        let g_before = self.search_generation_now();
        self.store
            .write_record_atomic(Path::new(&path), &record)
            .map_err(|e| e.to_string())?;

        self.after_mutation(
            g_before,
            &[&path],
            vec![(path.clone(), Some(record.clone()))],
            None,
        )?;

        Ok(json!({
            "path": record.path,
            "revision": record.revision,
            "content_sha256": record.content_sha256,
            "token_estimate": record.token_estimate,
            "type": record.record_type,
            "normalization": normalization_json(&normalized),
            "action": "created",
        }))
    }

    fn apply_revisioned_write(&self, params: RevisionedWrite) -> Result<Value, String> {
        let RevisionedWrite {
            path,
            expected_revision,
            new_content,
            normalized,
            agent,
            action,
            replacement_tags,
            task,
        } = params;
        let g_before = self.search_generation_now();
        match self.store.write_with_expected_revision_and_tags(
            Path::new(&path),
            expected_revision,
            new_content,
            &agent,
            replacement_tags,
            task,
        ) {
            Ok(record) => {
                self.after_mutation(
                    g_before,
                    &[&path],
                    vec![(path.clone(), Some(record.clone()))],
                    None,
                )?;
                Ok(json!({
                    "path": record.path,
                    "revision": record.revision,
                    "content_sha256": record.content_sha256,
                    "token_estimate": record.token_estimate,
                    "type": record.record_type,
                    "status": record.status,
                    "date": record.date,
                    "normalization": normalization_json(&normalized),
                    "action": action,
                }))
            }
            Err(mmu_core::StoreError::RevisionConflict { expected, actual }) => {
                let current_hash = self
                    .store
                    .read_record(Path::new(&path))
                    .map(|r| r.content_sha256)
                    .unwrap_or_default();
                Err(format!(
                    "revision conflict: expected {expected}, current revision is {actual} (hash {current_hash})"
                ))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn tool_memory_append(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let text = arg_str(args, "text")?;
        let agent = arg_str(args, "agent")?;
        let expected_revision =
            args.get("expected_revision")
                .and_then(Value::as_u64)
                .ok_or("missing required argument 'expected_revision'")? as u32;

        let current = self
            .store
            .read_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let new_content = format!("{}{}", current.content, text);
        mmu_core::persistent::check_record_size(Path::new(&path), &new_content)
            .map_err(|e| e.to_string())?;
        let normalized = normalize_record_input(&path, &current.summary, &new_content)
            .map_err(|e| e.to_string())?;

        self.apply_revisioned_write(RevisionedWrite {
            path,
            expected_revision,
            new_content: normalized.content.clone(),
            normalized,
            agent,
            action: "appended",
            replacement_tags: None,
            task: None,
        })
    }

    fn tool_memory_update(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let content = arg_str(args, "content")?;
        let agent = arg_str(args, "agent")?;
        let expected_revision =
            args.get("expected_revision")
                .and_then(Value::as_u64)
                .ok_or("missing required argument 'expected_revision'")? as u32;
        let replacement_tags = args
            .get("tags")
            .map(|value| {
                let values = value
                    .as_array()
                    .ok_or("argument 'tags' must be an array".to_string())?;
                Ok::<String, String>(
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(","),
                )
            })
            .transpose()?;
        let task = task_args(args)?;
        let current = self
            .store
            .read_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let normalized =
            normalize_record_input(&path, &current.summary, &content).map_err(|e| e.to_string())?;

        self.apply_revisioned_write(RevisionedWrite {
            path,
            expected_revision,
            new_content: normalized.content.clone(),
            normalized,
            agent,
            action: "updated",
            replacement_tags,
            task,
        })
    }

    /// Incrementally refreshes INDEX files for `index_paths` and applies the
    /// search delta. `expected_bumps` defaults to one generation advance when
    /// any change is search-visible.
    fn after_mutation(
        &self,
        g_before: u64,
        index_paths: &[&str],
        changes: Vec<(String, Option<MemoryRecord>)>,
        expected_bumps: Option<u64>,
    ) -> Result<(), String> {
        for path in index_paths {
            update_index_for_record(&self.store, Path::new(path)).map_err(|e| e.to_string())?;
        }
        let expected = expected_bumps
            .unwrap_or_else(|| u64::from(index_paths.iter().any(|path| search_visible(path))));
        self.apply_search_delta(g_before, expected, changes);
        Ok(())
    }

    fn tool_memory_move(&self, args: &Value) -> Result<Value, String> {
        let from_path = arg_str(args, "from_path")?;
        self.check_not_reserved(&from_path)?;
        let to_path = arg_str(args, "to_path")?;
        self.check_not_reserved(&to_path)?;

        // Locked and journaled here (not inside MemoryStore::move_record
        // itself) because trash_record/restore_record already acquire this
        // same per-path lock before calling move_record internally; locking
        // inside move_record would deadlock those callers against
        // themselves.
        let _guard =
            mmu_core::RecordLock::acquire(&self.store, &from_path).map_err(|e| e.to_string())?;

        let record_before = self.store.read_record(Path::new(&from_path)).ok();
        let g_before = self.search_generation_now();
        let result = self
            .store
            .move_record(Path::new(&from_path), Path::new(&to_path));

        let _ = mmu_core::append_journal_entry(
            &self.store,
            &mmu_core::JournalEntry {
                operation: "MOVE".to_string(),
                agent: "system".to_string(),
                path: from_path.clone(),
                old_revision: record_before.as_ref().map(|r| r.revision),
                old_hash_prefix: record_before
                    .as_ref()
                    .map(|r| r.content_sha256.chars().take(12).collect())
                    .unwrap_or_default(),
                new_revision: None,
                new_hash_prefix: String::new(),
                result: if result.is_ok() { "OK" } else { "FAILED" }.to_string(),
            },
        );

        result.map_err(|e| e.to_string())?;
        let moved = self.store.read_record(Path::new(&to_path)).ok();
        self.after_mutation(
            g_before,
            &[&from_path, &to_path],
            vec![(from_path.clone(), None), (to_path.clone(), moved)],
            None,
        )?;

        Ok(json!({
            "from_path": from_path,
            "to_path": to_path,
            "action": "moved",
        }))
    }

    fn tool_memory_delete(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;

        let g_before = self.search_generation_now();
        let trashed = self
            .store
            .trash_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let trashed_str = trashed.to_string_lossy().to_string();
        self.after_mutation(
            g_before,
            &[&path, &trashed_str],
            vec![(path.clone(), None)],
            None,
        )?;

        Ok(json!({
            "path": path,
            "trashed_path": trashed_str,
            "action": "trashed",
        }))
    }

    fn tool_memory_restore(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let trashed_str = format!("trash/{path}");

        let g_before = self.search_generation_now();
        self.store
            .restore_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let restored = self.store.read_record(Path::new(&path)).ok();
        self.after_mutation(
            g_before,
            &[&path, &trashed_str],
            vec![(path.clone(), restored)],
            None,
        )?;

        Ok(json!({
            "path": path,
            "action": "restored",
        }))
    }

    fn tool_memory_purge(&self, args: &Value) -> Result<Value, String> {
        let trashed_path = arg_str(args, "trashed_path")?;
        self.check_not_reserved(&trashed_path)?;
        let confirm = args
            .get("confirm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirm {
            return Err(
                "confirmation required: pass confirm=true to permanently purge".to_string(),
            );
        }

        let g_before = self.search_generation_now();
        self.store
            .purge_record(Path::new(&trashed_path))
            .map_err(|e| e.to_string())?;
        self.after_mutation(g_before, &[&trashed_path], Vec::new(), Some(1))?;

        Ok(json!({
            "trashed_path": trashed_path,
            "action": "purged",
        }))
    }

    fn tool_memory_task_cleanup(&self, args: &Value) -> Result<Value, String> {
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.task_cleanup(dry_run)
    }

    /// Finds expired task records and, unless `dry_run`, moves them to trash.
    /// Records under a top-level directory that owns its own `internal/`
    /// (a nested store) are left to that store's process.
    fn task_cleanup(&self, dry_run: bool) -> Result<Value, String> {
        let (index, _, _) = self.fresh_search_state()?;
        let now = time::OffsetDateTime::now_utc();
        let root = self.store.root();
        let expired: Vec<(String, String, String, &'static str)> = index
            .paths
            .values()
            .filter(|meta| meta.record_type == "TASK")
            .filter(|meta| {
                let first = meta.path.split('/').next().unwrap_or_default();
                !root.join(first).join("internal").is_dir()
            })
            .filter_map(|meta| {
                let status = meta.status.clone().unwrap_or_default();
                let date = meta.date.clone().unwrap_or_default();
                let reason =
                    mmu_core::record::task_expiry_reason(&status, &date, &meta.last_write, now)?;
                Some((meta.path.clone(), status, date, reason))
            })
            .collect();

        let mut trashed = 0u64;
        if !dry_run && !expired.is_empty() {
            let g_before = self.search_generation_now();
            let mut index_paths = Vec::new();
            let mut changes = Vec::new();
            let mut first_error = None;
            for (path, _, _, _) in &expired {
                match self.store.trash_record(Path::new(path)) {
                    Ok(trash_path) => {
                        trashed += 1;
                        index_paths.push(path.clone());
                        index_paths.push(trash_path.to_string_lossy().to_string());
                        changes.push((path.clone(), None));
                    }
                    Err(error) => {
                        first_error.get_or_insert(format!("{path}: {error}"));
                    }
                }
            }
            let refs: Vec<&str> = index_paths.iter().map(String::as_str).collect();
            self.after_mutation(g_before, &refs, changes, Some(trashed))?;
            if let Some(error) = first_error {
                return Err(format!(
                    "task cleanup trashed {trashed} record(s) then failed: {error}"
                ));
            }
        }

        Ok(json!({
            "expired": expired.iter().map(|(path, status, date, reason)| json!({
                "path": path,
                "status": status,
                "date": date,
                "reason": reason,
            })).collect::<Vec<_>>(),
            "trashed": trashed,
            "dry_run": dry_run,
        }))
    }

    /// Runs the task cleanup at most once per 24h, tracked by a stamp file.
    /// Failures are logged and never change the triggering tool's result.
    fn run_periodic_task_cleanup(&self) {
        let internal = self.store.root().join("internal");
        let stamp = fs::read_to_string(internal.join(TASK_CLEANUP_STAMP)).ok();
        if !mmu_core::record::rfc3339_stale(stamp.as_deref(), TASK_CLEANUP_INTERVAL_SECONDS) {
            return;
        }
        if let Err(error) = self.task_cleanup(false) {
            eprintln!("[master-memory-unit] task cleanup failed: {error}");
        }
        let written = fs::create_dir_all(&internal).and_then(|()| {
            mmu_core::atomic_write_bytes(
                &internal,
                TASK_CLEANUP_STAMP,
                mmu_core::record::now_rfc3339().as_bytes(),
            )
        });
        if let Err(error) = written {
            eprintln!("[master-memory-unit] task cleanup failed: {error}");
        }
    }

    fn tool_memory_prune_empty(&self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.check_namespace_not_reserved(namespace)?;
        let confirm = args
            .get("confirm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirm {
            return Err(
                "confirmation required: pass confirm=true to remove index-only empty namespaces"
                    .to_string(),
            );
        }

        let normalized = namespace.trim_matches('/');
        if normalized
            .split('/')
            .next()
            .is_some_and(|name| mmu_core::default_skip_top_level_dirs().contains(&name))
        {
            return Err(format!(
                "RESERVED_PATH: namespace '{namespace}' is operational and cannot be pruned"
            ));
        }

        let target = self
            .store
            .resolve_dir(Path::new(normalized))
            .map_err(|e| e.to_string())?;
        let mut pruned = Vec::new();
        prune_index_only_namespaces(
            self.store.root(),
            &target,
            normalized.is_empty(),
            normalized.is_empty(),
            &mut pruned,
        )?;
        pruned.sort();

        let reindexed = self.tool_memory_reindex(&json!({"namespace": ""}))?;
        Ok(json!({
            "namespace": normalized,
            "pruned_count": pruned.len(),
            "pruned_namespaces": pruned,
            "indexed_paths": reindexed["indexed_paths"],
            "action": "pruned_empty_namespaces",
        }))
    }

    fn tool_memory_normalize(&self, args: &Value) -> Result<Value, String> {
        let action = arg_str(args, "action")?;
        if !matches!(action.as_str(), "dry_run" | "apply" | "recover") {
            return Err("action must be one of dry_run, apply, recover".to_string());
        }
        if action == "recover" {
            let transaction_id = arg_str(args, "transaction_id")?;
            return self.recover_normalization(&transaction_id);
        }

        let namespaces = if let Some(values) = args.get("namespaces").and_then(Value::as_array) {
            values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "namespace must be a string".to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            discover_normalization_namespaces(self.store.root())?
        };
        validate_normalization_namespaces(self.store.root(), &namespaces)?;

        let mut entries = collect_normalization_entries(self.store.root(), &namespaces)?;
        resolve_normalization_collisions(&mut entries);
        let manifest_sha256 = normalization_manifest_hash(&entries);
        let changed = entries.iter().filter(|e| e.changed).count();
        let literal = entries
            .iter()
            .map(|e| e.literal_em_dash_count)
            .sum::<usize>();
        let entities = entries
            .iter()
            .map(|e| e.em_dash_entity_count)
            .sum::<usize>();
        let protected = entries
            .iter()
            .map(|e| e.protected_token_count)
            .sum::<usize>();

        if action == "dry_run" {
            return Ok(json!({
                "action": "dry_run",
                "namespaces": namespaces,
                "manifest_sha256": manifest_sha256,
                "record_count": entries.len(),
                "changed_records": changed,
                "unchanged_records": entries.len() - changed,
                "failed_records": 0,
                "skipped_records": 0,
                "renamed_records": 0,
                "case_collision_count": 0,
                "literal_u2014_count": literal,
                "em_dash_entity_count": entities,
                "protected_token_count": protected,
                "diagnostics": [],
                "records": entries.iter().map(NormalizationEntry::summary_json).collect::<Vec<_>>()
            }));
        }

        let expected = arg_str(args, "expected_manifest_sha256")?;
        if expected != manifest_sha256 {
            return Err(format!(
                "manifest mismatch: expected {expected}, current {manifest_sha256}"
            ));
        }
        let agent = arg_str(args, "agent")?;
        let txid = format!("NORMALIZE_{manifest_sha256}");
        let repair_dir = self.store.root().join("internal").join("repair");
        fs::create_dir_all(&repair_dir).map_err(|e| e.to_string())?;
        let snapshots = entries
            .iter()
            .map(|e| {
                json!({
                    "path": e.path.clone(),
                    "serialized": e.original_serialized.clone(),
                    "sha256": e.original_serialized_sha256.clone()
                })
            })
            .collect::<Vec<_>>();
        let wrapper = json!({
            "STATUS": "PREPARED",
            "TRANSACTION_ID": txid,
            "MANIFEST_SHA256": manifest_sha256,
            "SNAPSHOTS": snapshots
        });
        let wrapper_bytes = serde_json::to_vec(&wrapper).map_err(|e| e.to_string())?;
        mmu_core::atomic_write_bytes(&repair_dir, &txid, &wrapper_bytes)
            .map_err(|e| e.to_string())?;

        let mut written = Vec::new();
        for entry in entries.iter().filter(|entry| entry.changed) {
            if entry.duplicate {
                self.store
                    .repair_move_record(Path::new(&entry.path), Path::new(&entry.destination))
                    .map_err(|error| error.to_string())?;
                written.push(entry.destination.clone());
                continue;
            }
            if entry.destination != entry.path {
                self.store
                    .repair_move_record(Path::new(&entry.path), Path::new(&entry.destination))
                    .map_err(|error| error.to_string())?;
            }
            let current_path = if entry.destination != entry.path {
                &entry.destination
            } else {
                &entry.path
            };
            let raw = fs::read_to_string(self.store.root().join(current_path))
                .map_err(|error| error.to_string())?;
            let mut record = MemoryRecord::parse(&raw).map_err(|error| error.to_string())?;
            record.path = entry.destination.clone();
            record.apply_normalization(
                entry.proposed_summary.clone(),
                entry.proposed_content.clone(),
                &agent,
            );
            if let Err(error) = self
                .store
                .write_record_atomic(Path::new(&entry.destination), &record)
            {
                for path in written.iter().rev() {
                    if let Some(snapshot) = entries.iter().find(|item| &item.path == path) {
                        let _ = self.store.restore_exact_snapshot(
                            Path::new(path),
                            &snapshot.original_serialized,
                            &snapshot.original_serialized_sha256,
                        );
                    }
                }
                return Err(format!("normalization failed: {error}; rollback attempted"));
            }
            written.push(entry.destination.clone());
        }
        let _ = self.tool_memory_reindex(&json!({"namespace": ""}))?;
        let committed = json!({"STATUS":"COMMITTED","TRANSACTION_ID":txid,"MANIFEST_SHA256":manifest_sha256,"SNAPSHOTS":snapshots});
        let committed_bytes = serde_json::to_vec(&committed).map_err(|e| e.to_string())?;
        mmu_core::atomic_write_bytes(&repair_dir, &txid, &committed_bytes)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "action":"apply", "transaction_id": txid, "recovery_path": format!("internal/repair/{txid}"),
            "manifest_sha256": manifest_sha256, "record_count": entries.len(), "changed_records": changed,
            "unchanged_records": entries.len() - changed, "failed_records": 0, "renamed_records": 0,
            "literal_u2014_count": literal, "em_dash_entity_count": entities,
            "protected_token_count": protected
        }))
    }

    fn recover_normalization(&self, transaction_id: &str) -> Result<Value, String> {
        if !transaction_id.starts_with("NORMALIZE_")
            || transaction_id.contains('/')
            || transaction_id.contains('\\')
        {
            return Err("invalid transaction_id".to_string());
        }
        let path = self
            .store
            .root()
            .join("internal")
            .join("repair")
            .join(transaction_id);
        let value: Value = serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let snapshots = value
            .get("SNAPSHOTS")
            .and_then(Value::as_array)
            .ok_or_else(|| "malformed transaction".to_string())?;
        for snapshot in snapshots.iter().rev() {
            let rel = snapshot
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "malformed snapshot".to_string())?;
            let serialized = snapshot
                .get("serialized")
                .and_then(Value::as_str)
                .ok_or_else(|| "malformed snapshot".to_string())?;
            let hash = snapshot
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| "malformed snapshot".to_string())?;
            if sha256_hex(serialized.as_bytes()) != hash {
                return Err(format!("tampered backup: {rel}"));
            }
            self.store
                .restore_exact_snapshot(Path::new(rel), serialized, hash)
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({"action":"recover","transaction_id":transaction_id,"status":"RECOVERED"}))
    }

    fn tool_memory_validate(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let dir = if namespace.is_empty() {
            self.store.root().to_path_buf()
        } else {
            self.store.root().join(&namespace)
        };
        if !dir.is_dir() {
            return Err(format!("namespace not found: {namespace}"));
        }

        let mut violations = Vec::new();
        validate_dir_recursive(&dir, namespace.is_empty(), &mut violations);
        let diagnostics = violations
            .iter()
            .map(|message| json!({"kind": "violation", "message": message}))
            .collect::<Vec<_>>();

        Ok(json!({
            "namespace": namespace,
            "valid": violations.is_empty(),
            "violations": violations,
            "diagnostics": diagnostics,
        }))
    }

    fn tool_memory_reindex(&self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.check_namespace_not_reserved(namespace)?;

        let _rebuild_guard = self
            .search_rebuild_lock
            .lock()
            .expect("search rebuild lock poisoned");
        self.wait_for_clean_search()?;
        let recovered_locks =
            mmu_core::recover_abandoned_locks(&self.store, ABANDONED_LOCK_MAX_AGE_SECONDS)
                .unwrap_or(0);
        let search_dir = self.store.root().join("internal").join("search");

        for _attempt in 0..3 {
            let generation = self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?;
            rebuild_indexes_recursive(&self.store, self.store.root(), Path::new(""))?;
            let search_index = SearchIndex::build_from_store_with_policy(&self.store, &self.policy)
                .map_err(|error| error.to_string())?;
            if self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?
                != generation
            {
                continue;
            }
            self.wait_for_clean_search()?;
            if self
                .store
                .search_generation()
                .map_err(|error| error.to_string())?
                != generation
            {
                continue;
            }
            fs::create_dir_all(&search_dir).map_err(|error| error.to_string())?;
            SearchSnapshot::new(generation, search_index.clone())
                .save(&search_dir)
                .map_err(|error| error.to_string())?;
            let search_index = Arc::new(search_index);
            self.publish_search_state(search_index.clone(), generation, "rebuilt");
            return Ok(json!({
                "namespace": namespace,
                "indexed_paths": search_index.paths.len(),
                "generation": generation,
                "recovered_abandoned_locks": recovered_locks,
                "action": "reindexed",
            }));
        }
        Err("SEARCH_INDEX_BUSY".to_string())
    }

    fn tool_memory_stats(&self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace").and_then(Value::as_str).unwrap_or("");
        self.check_namespace_not_reserved(namespace)?;
        let mut index =
            regenerate_index(&self.store, Path::new(namespace)).map_err(|e| e.to_string())?;

        if namespace.is_empty() {
            if let Ok(unit_index) = regenerate_index(&self.store, Path::new("unit")) {
                index.recursive_memory_count = index
                    .recursive_memory_count
                    .saturating_sub(unit_index.recursive_memory_count);
                index.recursive_bytes = index
                    .recursive_bytes
                    .saturating_sub(unit_index.recursive_bytes);
                index.recursive_tokens = index
                    .recursive_tokens
                    .saturating_sub(unit_index.recursive_tokens);
            }
            index
                .entries
                .retain(|e| !mmu_core::default_skip_top_level_dirs().contains(&e.name.as_str()));
            index.direct_dir_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Dir))
                .count() as u64;
            index.direct_memory_count = index
                .entries
                .iter()
                .filter(|e| matches!(e.kind, mmu_core::EntryKind::Memory))
                .count() as u64;
        }

        Ok(json!({
            "namespace": index.namespace,
            "recursive_memory_count": index.recursive_memory_count,
            "recursive_bytes": index.recursive_bytes,
            "recursive_tokens": index.recursive_tokens,
            "direct_dir_count": index.direct_dir_count,
            "direct_memory_count": index.direct_memory_count,
        }))
    }

    fn tool_memory_history(&self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let history = mmu_core::history_for_path(&self.store, &path).map_err(|e| e.to_string())?;

        Ok(json!({
            "path": path,
            "entries": history.iter().map(|(timestamp, entry)| json!({
                "timestamp": timestamp,
                "operation": entry.operation,
                "agent": entry.agent,
                "old_revision": entry.old_revision,
                "old_hash_prefix": entry.old_hash_prefix,
                "new_revision": entry.new_revision,
                "new_hash_prefix": entry.new_hash_prefix,
                "result": entry.result,
            })).collect::<Vec<_>>(),
        }))
    }

    fn tool_memory_leak_audit(&self, args: &Value) -> Result<Value, String> {
        let max_depth = args.get("max_depth").and_then(Value::as_u64).unwrap_or(6) as usize;
        let scan_dirs: Vec<std::path::PathBuf> =
            match args.get("scan_dirs").and_then(Value::as_array) {
                Some(dirs) => dirs
                    .iter()
                    .filter_map(|value| value.as_str().map(std::path::PathBuf::from))
                    .collect(),
                None => mmu_core::default_risk_dirs(),
            };
        let hits = mmu_core::scan_for_leaks(&scan_dirs, self.store.root(), max_depth);
        Ok(json!({
            "scanned_dirs": scan_dirs.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>(),
            "confinement_root": self.store.root().display().to_string(),
            "leak_count": hits.len(),
            "leaks": hits.iter().map(|hit| json!({
                "path": hit.path.display().to_string(),
                "marker": hit.marker,
            })).collect::<Vec<_>>(),
        }))
    }
}
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
#[derive(Debug, Clone)]
struct NormalizationEntry {
    path: String,
    destination: String,
    original_serialized: String,
    original_serialized_sha256: String,
    proposed_serialized_sha256: String,
    semantic_hash: String,
    proposed_summary: String,
    proposed_content: String,
    changed: bool,
    duplicate: bool,
    literal_em_dash_count: usize,
    em_dash_entity_count: usize,
    protected_token_count: usize,
    protected_token_fingerprint: String,
    correction_reasons: Vec<String>,
}

impl NormalizationEntry {
    fn summary_json(&self) -> Value {
        json!({
            "path": self.path,
        "semantic_hash": self.semantic_hash,
        "duplicate": self.duplicate,
            "original_path": self.path,
            "canonical_path": self.destination,
            "proposed_destination": self.destination,
            "changed": self.changed,
            "original_serialized_sha256": self.original_serialized_sha256,
            "proposed_serialized_sha256": self.proposed_serialized_sha256,
            "correction_reasons": self.correction_reasons,
            "literal_u2014_count": self.literal_em_dash_count,
            "em_dash_entity_count": self.em_dash_entity_count,
            "protected_token_count": self.protected_token_count,
            "protected_token_fingerprint": self.protected_token_fingerprint
        })
    }
}

fn normalization_manifest_hash(entries: &[NormalizationEntry]) -> String {
    let mut bytes = Vec::new();
    for entry in entries {
        bytes.extend_from_slice(entry.path.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(entry.destination.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(entry.original_serialized_sha256.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(entry.proposed_serialized_sha256.as_bytes());
        bytes.push(b'\n');
    }
    sha256_hex(&bytes)
}

fn discover_normalization_namespaces(root: &Path) -> Result<Vec<String>, String> {
    let mut namespaces = fs::read_dir(root)
        .map_err(|e| format!("cannot enumerate memory root: {e}"))?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            let file_type = entry.file_type().ok()?;
            (file_type.is_dir()
                && !file_type.is_symlink()
                && !mmu_core::default_skip_top_level_dirs().contains(&name.as_str()))
            .then_some(name)
        })
        .collect::<Vec<_>>();
    namespaces.sort();
    Ok(namespaces)
}

fn validate_normalization_namespaces(root: &Path, namespaces: &[String]) -> Result<(), String> {
    if namespaces.is_empty() {
        return Err("namespaces must be non-empty".to_string());
    }
    let mut sorted = namespaces.to_vec();
    sorted.sort();
    if sorted != namespaces || namespaces.windows(2).any(|w| w[0] == w[1]) {
        return Err("namespaces must be sorted and unique".to_string());
    }
    for namespace in namespaces {
        if namespace.is_empty()
            || namespace.contains('/')
            || !mmu_core::is_valid_dir_name(namespace)
        {
            return Err(format!("invalid first-level namespace '{namespace}'"));
        }
        if mmu_core::default_skip_top_level_dirs().contains(&namespace.as_str()) {
            return Err(format!("reserved namespace '{namespace}'"));
        }
        let metadata = fs::symlink_metadata(root.join(namespace))
            .map_err(|e| format!("cannot inspect {namespace}: {e}"))?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(format!("namespace is not a regular directory: {namespace}"));
        }
    }
    Ok(())
}
fn collect_normalization_entries(
    root: &Path,
    namespaces: &[String],
) -> Result<Vec<NormalizationEntry>, String> {
    let mut paths = Vec::new();
    for namespace in namespaces {
        collect_record_paths(root.join(namespace), namespace, &mut paths)?;
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    let mut entries = Vec::new();
    for (path, full) in paths {
        let original_serialized =
            fs::read_to_string(&full).map_err(|e| format!("cannot read {path}: {e}"))?;
        let record = match MemoryRecord::parse(&original_serialized) {
            Ok(record) => record,
            Err(_) => continue,
        };
        let destination = mmu_core::canonicalize_memory_path(Path::new(&path), true)
            .map_err(|e| format!("cannot canonicalize {path}: {e}"))?
            .to_string_lossy()
            .to_string();
        let summary = normalize_human_readable("summary", &path, &record.summary)
            .map_err(|e| e.to_string())?;
        let content = normalize_human_readable("content", &path, &record.content)
            .map_err(|e| e.to_string())?;
        let mut proposed = record.clone();
        proposed.path = destination.clone();
        proposed.summary = summary.text.clone();
        proposed.content = content.text.clone();
        let semantic_hash = sha256_hex(
            format!(
                "{}\0{}\0{}",
                proposed.summary,
                proposed.tags.join(","),
                proposed.content
            )
            .as_bytes(),
        );
        let changed = proposed.path != record.path
            || destination != path
            || proposed.summary != record.summary
            || proposed.content != record.content;
        let proposed_serialized = if changed {
            proposed.serialize()
        } else {
            original_serialized.clone()
        };
        let mut correction_reasons = Vec::new();
        if destination != path {
            correction_reasons.push("canonical_path".to_string());
        }
        if proposed.path != record.path {
            correction_reasons.push("stale_envelope_path".to_string());
        }
        if proposed.summary != record.summary || proposed.content != record.content {
            correction_reasons.push("human_readable_normalization".to_string());
        }
        entries.push(NormalizationEntry {
            path,
            destination,
            original_serialized_sha256: sha256_hex(original_serialized.as_bytes()),
            proposed_serialized_sha256: sha256_hex(proposed_serialized.as_bytes()),
            semantic_hash,
            original_serialized,
            proposed_summary: summary.text,
            proposed_content: content.text,
            changed,
            duplicate: false,
            literal_em_dash_count: summary.literal_em_dash_count + content.literal_em_dash_count,
            em_dash_entity_count: summary.em_dash_entity_count + content.em_dash_entity_count,
            protected_token_count: summary.protected_token_count + content.protected_token_count,
            protected_token_fingerprint: format!(
                "{}:{}",
                summary.protected_token_fingerprint, content.protected_token_fingerprint
            ),
            correction_reasons,
        });
    }
    Ok(entries)
}

fn collect_record_paths(
    dir: PathBuf,
    relative: &str,
    paths: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries = fs::read_dir(&dir)
        .map_err(|e| format!("cannot read {relative}: {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cannot enumerate {relative}: {e}"))?;

    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
        let child = format!("{relative}/{name}");
        if file_type.is_symlink() {
            return Err(format!("symlink encountered: {child}"));
        }
        if file_type.is_dir() {
            if !mmu_core::is_valid_dir_name(&name) {
                return Err(format!("invalid directory name: {child}"));
            }
            collect_record_paths(path, &child, paths)?;
        } else if file_type.is_file() && name != "INDEX" {
            if !mmu_core::is_valid_file_name(&name) {
                return Err(format!("invalid record name: {child}"));
            }
            paths.push((child, path));
        } else if !file_type.is_file() {
            return Err(format!("unsupported filesystem item: {child}"));
        }
    }
    Ok(())
}
fn resolve_normalization_collisions(entries: &mut [NormalizationEntry]) {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        groups
            .entry(entry.destination.clone())
            .or_default()
            .push(index);
    }
    for (destination, mut indexes) in groups {
        if indexes.len() < 2 {
            continue;
        }
        indexes.sort_by(|left, right| {
            let left_canonical = entries[*left].path == destination;
            let right_canonical = entries[*right].path == destination;
            right_canonical
                .cmp(&left_canonical)
                .then_with(|| entries[*left].path.cmp(&entries[*right].path))
        });
        let preferred = indexes[0];
        let preferred_hash = entries[preferred].semantic_hash.clone();
        let mut used = BTreeMap::new();
        used.insert(destination.clone(), preferred);
        for index in indexes.into_iter().skip(1) {
            if entries[index].semantic_hash == preferred_hash {
                entries[index].duplicate = true;
                entries[index].destination = format!("trash/{}", entries[index].path);
                entries[index].changed = true;
                entries[index]
                    .correction_reasons
                    .push("semantic_duplicate".to_string());
                continue;
            }
            let destination_path = Path::new(&destination);
            let parent = destination_path.parent().unwrap_or(Path::new(""));
            let filename = destination_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("RECORD");
            let mut prefix_len = 8;
            loop {
                let prefix: String = entries[index]
                    .semantic_hash
                    .chars()
                    .take(prefix_len)
                    .collect::<String>()
                    .to_ascii_uppercase();
                let candidate = parent.join(format!("{filename}_{prefix}"));
                let candidate = candidate.to_string_lossy().to_string();
                if let Entry::Vacant(slot) = used.entry(candidate.clone()) {
                    entries[index].destination = candidate.clone();
                    entries[index].changed = true;
                    entries[index]
                        .correction_reasons
                        .push("hash_suffix_collision".to_string());
                    slot.insert(index);
                    break;
                }
                prefix_len += 4;
            }
        }
    }
}

fn rebuild_indexes_recursive(
    store: &MemoryStore,
    dir: &Path,
    relative: &Path,
) -> Result<(), String> {
    regenerate_index(store, relative).map_err(|error| error.to_string())?;
    let entries =
        fs::read_dir(dir).map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        // The root and nested stores (a directory owning `internal/`) keep
        // their operational namespaces out of the INDEX tree.
        if (relative.as_os_str().is_empty() || dir.join("internal").is_dir())
            && mmu_core::default_skip_top_level_dirs().contains(&name.as_str())
        {
            continue;
        }
        // Like regenerate_index: directories with non-canonical names (e.g. a
        // nested store such as `ccunit-remote`) are not namespaces here.
        if !mmu_core::is_valid_dir_name(&name) || !mmu_core::is_singular_name(&name) {
            continue;
        }
        let child = relative.join(&name);
        rebuild_indexes_recursive(store, &entry.path(), &child)?;
    }
    Ok(())
}

fn prune_index_only_namespaces(
    root: &Path,
    dir: &Path,
    is_store_root: bool,
    keep_self: bool,
    pruned: &mut Vec<String>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read namespace {}: {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cannot enumerate namespace {}: {e}", dir.display()))?;

    for entry in entries {
        let file_type = entry
            .file_type()
            .map_err(|e| format!("cannot inspect {}: {e}", entry.path().display()))?;
        if !file_type.is_dir() {
            continue;
        }
        if is_store_root && mmu_core::is_top_level_reserved_dir(&entry.path()) {
            continue;
        }
        prune_index_only_namespaces(root, &entry.path(), false, false, pruned)?;
    }

    if keep_self {
        return Ok(());
    }

    let remaining = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot re-read namespace {}: {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cannot enumerate namespace {}: {e}", dir.display()))?;
    let removable = remaining.iter().all(|entry| {
        entry.file_type().is_ok_and(|file_type| file_type.is_file()) && entry.file_name() == "INDEX"
    });
    if !removable {
        return Ok(());
    }

    let index_path = dir.join("INDEX");
    if index_path.exists() {
        std::fs::remove_file(&index_path).map_err(|e| {
            format!(
                "cannot remove generated index {}: {e}",
                index_path.display()
            )
        })?;
    }
    std::fs::remove_dir(dir)
        .map_err(|e| format!("cannot remove empty namespace {}: {e}", dir.display()))?;
    if let Some(parent) = dir.parent() {
        if let Ok(handle) = std::fs::File::open(parent) {
            handle
                .sync_all()
                .map_err(|e| format!("cannot sync namespace {}: {e}", parent.display()))?;
        }
    }
    let relative = dir
        .strip_prefix(root)
        .map_err(|e| format!("cannot relativize namespace {}: {e}", dir.display()))?
        .to_string_lossy()
        .replace('\\', "/");
    pruned.push(relative);
    Ok(())
}

/// Validates one namespace directory. `is_top_level` restricts skipping
/// operational top-level namespaces to the store root. A same-named
/// directory deeper in the tree remains a legitimate memory namespace.
fn validate_dir_recursive(dir: &Path, is_top_level: bool, violations: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            violations.push(format!("cannot read directory {}: {e}", dir.display()));
            return;
        }
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let file_type = match entry.file_type() {
            Ok(t) => t,
            Err(e) => {
                violations.push(format!("cannot stat {}: {e}", entry.path().display()));
                continue;
            }
        };
        if file_type.is_symlink() {
            violations.push(format!(
                "symlink is not permitted: {}",
                entry.path().display()
            ));
            continue;
        }

        if file_type.is_dir() {
            if is_top_level && mmu_core::is_top_level_reserved_dir(&entry.path()) {
                continue;
            }
            if !mmu_core::is_valid_dir_name(&name) {
                violations.push(format!(
                    "invalid directory name: {}",
                    entry.path().display()
                ));
                continue;
            }
            if !mmu_core::is_singular_name(&name) {
                violations.push(format!(
                    "non-singular directory name '{}' suggests '{}'",
                    name,
                    mmu_core::singularize_name(&name)
                ));
            }
            if !entry.path().join("INDEX").is_file() {
                violations.push(format!("missing INDEX in {}", entry.path().display()));
            }
            validate_dir_recursive(&entry.path(), false, violations);
        } else if file_type.is_file() {
            if name == "INDEX" {
                continue;
            }
            if !mmu_core::is_valid_file_name(&name) {
                violations.push(format!("invalid file name: {}", entry.path().display()));
                continue;
            }
            match std::fs::read_to_string(entry.path()) {
                Ok(raw) => match MemoryRecord::parse(&raw) {
                    Ok(record) => {
                        if !mmu_core::is_singular_name(&name) {
                            violations.push(format!(
                                "non-singular file name '{}' suggests '{}'",
                                name,
                                mmu_core::singularize_name(&name)
                            ));
                        }
                        if let Err(error) = mmu_core::validate_record_fields(
                            &record.path,
                            &record.summary,
                            &record.content,
                        ) {
                            violations.push(error.to_string());
                        }
                        if let Err(mmu_core::StoreError::RecordTooLarge { tokens }) =
                            mmu_core::persistent::check_record_size(
                                Path::new(&record.path),
                                &record.content,
                            )
                        {
                            violations.push(format!("RECORD_TOO_LARGE {} {tokens}", record.path));
                        }
                    }
                    Err(error) => violations.push(format!(
                        "malformed record {}: {error}",
                        entry.path().display()
                    )),
                },
                Err(error) => {
                    violations.push(format!("cannot read {}: {error}", entry.path().display()))
                }
            }
        }
    }
}

fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| format!("missing required argument '{key}'"))
}

/// Parses optional task arguments `(type, status, date)`. Returns None when
/// none of them is present. `type` is lowercased; empty means unchanged.
fn task_args(args: &Value) -> Result<Option<mmu_core::persistent::TaskUpdate>, String> {
    let field = |key: &str| -> Result<Option<String>, String> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(format!("argument '{key}' must be a string")),
        }
    };
    let kind = field("type")?;
    let status = field("status")?;
    let date = field("date")?;
    if kind.is_none() && status.is_none() && date.is_none() {
        return Ok(None);
    }
    Ok(Some((
        kind.map(|k| k.trim().to_ascii_lowercase())
            .unwrap_or_default(),
        status,
        date,
    )))
}

/// Canonicalizes every path argument of `name` before any other check:
/// ASCII case is fixed, invalid names fail with a suggested valid path.
fn canonicalize_path_args(name: &str, args: &Value) -> Result<Value, String> {
    let (record_keys, namespace_keys): (&[&str], &[&str]) = match name {
        "memory_read" | "memory_write" | "memory_append" | "memory_update" | "memory_delete"
        | "memory_restore" | "memory_history" => (&["path"], &[]),
        "memory_move" => (&["from_path", "to_path"], &[]),
        "memory_purge" => (&["trashed_path"], &[]),
        "memory_list" | "memory_get_index" | "memory_validate" | "memory_reindex"
        | "memory_stats" | "memory_prune_empty" => (&[], &["namespace"]),
        "memory_search" | "memory_context_pack" => (&[], &["namespace_filter"]),
        _ => (&[], &[]),
    };
    let mut canonical = args.clone();
    for (keys, final_is_file) in [(record_keys, true), (namespace_keys, false)] {
        for key in keys {
            if let Some(raw) = args.get(*key).and_then(Value::as_str) {
                canonical[*key] = json!(resolve_input_path(raw, final_is_file)?);
            }
        }
    }
    Ok(canonical)
}

/// Pure helper: given a tool name, its arguments, and the success payload,
/// return the activity events that should be published.
fn activity_for_success(
    name: &str,
    args: &Value,
    payload: &Value,
) -> Vec<(ActivityEventType, String)> {
    match name {
        "memory_read" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Read, path.to_string())]
        }
        "memory_search" => {
            let path = payload
                .get("hits")
                .and_then(Value::as_array)
                .and_then(|hits| hits.first())
                .and_then(|hit| hit.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            vec![(ActivityEventType::Search, path.to_string())]
        }
        "memory_context_pack" => {
            let chunks = payload.get("chunks").and_then(Value::as_array);
            if let Some(chunks) = chunks {
                chunks
                    .iter()
                    .filter_map(|c| {
                        c.get("path")
                            .and_then(Value::as_str)
                            .map(|p| (ActivityEventType::Recall, p.to_string()))
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        "memory_write" | "memory_append" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_update" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Update, path.to_string())]
        }
        "memory_move" => {
            let from = args.get("from_path").and_then(Value::as_str).unwrap_or("");
            let to = args.get("to_path").and_then(Value::as_str).unwrap_or("");
            let mut events = Vec::with_capacity(2);
            if !from.is_empty() {
                events.push((ActivityEventType::Delete, from.to_string()));
            }
            if !to.is_empty() {
                events.push((ActivityEventType::Write, to.to_string()));
            }
            events
        }
        "memory_delete" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Delete, path.to_string())]
        }
        "memory_restore" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_purge" => {
            let trashed = args
                .get("trashed_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let clean = trashed.strip_prefix("trash/").unwrap_or(trashed);
            vec![(ActivityEventType::Delete, clean.to_string())]
        }
        "memory_history" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Recall, path.to_string())]
        }
        "memory_normalize" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("dry_run");
            let event = if action == "dry_run" {
                ActivityEventType::Recall
            } else {
                ActivityEventType::Update
            };
            let namespace = args
                .get("namespaces")
                .and_then(Value::as_array)
                .and_then(|values| values.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            vec![(event, namespace.to_string())]
        }
        "memory_list" | "memory_get_index" | "memory_validate" | "memory_reindex"
        | "memory_stats" => {
            let ns = args.get("namespace").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Recall, ns.to_string())]
        }
        _ => Vec::new(),
    }
}

/// Pure helper: given a tool name and its arguments (the REQUEST, not the
/// response), return the activity-lifecycle events that should be started
/// before the tool executes. Mirrors `activity_for_success`'s field names,
/// but reads paths from `args` since the request-time path is known before
/// execution — only covers tools whose target path(s) are visible up front.
fn activity_for_start(name: &str, args: &Value) -> Vec<(ActivityEventType, String)> {
    match name {
        "memory_read" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Read, path.to_string())]
        }
        "memory_write" | "memory_append" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_update" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Update, path.to_string())]
        }
        "memory_delete" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Delete, path.to_string())]
        }
        "memory_restore" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            vec![(ActivityEventType::Write, path.to_string())]
        }
        "memory_purge" => {
            let trashed = args
                .get("trashed_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let clean = trashed.strip_prefix("trash/").unwrap_or(trashed);
            vec![(ActivityEventType::Delete, clean.to_string())]
        }
        "memory_move" => {
            let from = args.get("from_path").and_then(Value::as_str).unwrap_or("");
            let to = args.get("to_path").and_then(Value::as_str).unwrap_or("");
            let mut events = Vec::with_capacity(2);
            if !from.is_empty() {
                events.push((ActivityEventType::Delete, from.to_string()));
            }
            if !to.is_empty() {
                events.push((ActivityEventType::Write, to.to_string()));
            }
            events
        }
        "memory_normalize" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("dry_run");
            let event = if action == "dry_run" {
                ActivityEventType::Read
            } else {
                ActivityEventType::Update
            };
            let namespace = args
                .get("namespaces")
                .and_then(Value::as_array)
                .and_then(|values| values.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            vec![(event, namespace.to_string())]
        }
        _ => Vec::new(),
    }
}

fn index_summary(index: &IndexFile) -> Value {
    json!({
        "namespace": index.namespace,
        "parent_namespace": index.parent_namespace,
        "direct_dir_count": index.direct_dir_count,
        "direct_memory_count": index.direct_memory_count,
        "recursive_memory_count": index.recursive_memory_count,
        "recursive_bytes": index.recursive_bytes,
        "recursive_tokens": index.recursive_tokens,
        "entries": index.entries.iter().map(|e| json!({
            "kind": format!("{:?}", e.kind),
            "name": e.name,
            "summary": e.summary,
            "tags": e.tags,
            "revision": e.revision,
            "bytes": e.content_bytes,
            "tokens": e.token_estimate,
            "last_write": e.last_write,
        })).collect::<Vec<_>>(),
    })
}

/// Processes one newline-delimited JSON-RPC 2.0 request line and returns the
/// response line to write (or `None` for notifications, which get no reply).
pub fn handle_line(handler: &mut McpHandler, line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let request: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => {
            return Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})
                    .to_string(),
            )
        }
    };

    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let empty_params = json!({});
    let params = request.get("params").unwrap_or(&empty_params);

    if id.is_none() {
        let _ = handler.handle_request(method, params);
        return None;
    }

    let response = match handler.handle_request(method, params) {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    };
    Some(response.to_string())
}

pub fn run_stdio_loop<R: BufRead, W: Write>(
    handler: &mut McpHandler,
    mut input: R,
    mut output: W,
) -> io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes_read = input.read_line(&mut line)?;
        if bytes_read == 0 {
            break;
        }
        if let Some(response) = handle_line(handler, &line) {
            output.write_all(response.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let root = env::var("MMU_ROOT").unwrap_or_else(|_| DEFAULT_MEMORY_ROOT.to_string());
    let mut handler = McpHandler::new(root).expect("failed to open memory store");
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_stdio_loop(&mut handler, stdin.lock(), stdout.lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_handler() -> (McpHandler, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_mcp_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let handler = McpHandler::new(&dir).unwrap();
        // Skip the once-a-day task cleanup so tests see only their own calls.
        std::fs::create_dir_all(dir.join("internal")).unwrap();
        mmu_core::atomic_write_bytes(
            &dir.join("internal"),
            TASK_CLEANUP_STAMP,
            mmu_core::record::now_rfc3339().as_bytes(),
        )
        .unwrap();
        (handler, dir)
    }

    #[test]
    fn initialize_returns_protocol_and_server_info() {
        let (mut handler, dir) = temp_handler();
        let result = handler.handle_request("initialize", &json!({})).unwrap();
        assert_eq!(result["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tools_list_includes_expected_tool_names() {
        let (mut handler, dir) = temp_handler();
        let result = handler.handle_request("tools/list", &json!({})).unwrap();
        let names: Vec<String> = result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for expected in [
            "memory_list",
            "memory_search",
            "memory_read",
            "memory_write",
            "memory_context_pack",
            "memory_move",
            "memory_delete",
            "memory_restore",
            "memory_prune_empty",
            "memory_history",
            "memory_leak_audit",
        ] {
            assert!(
                names.contains(&expected.to_string()),
                "missing tool {expected}"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn search_and_context_pack_exclude_operational_namespaces() {
        let (mut handler, dir) = temp_handler();
        for path in [
            "development/ACTIVE",
            "trash/migration_backup/OLD",
            "internal/fixture/HIDDEN",
        ] {
            let call = json!({
                "name": "memory_write",
                "arguments": {
                    "path": path,
                    "summary": "UNIQUE OPERATIONAL EXCLUSION NEEDLE",
                    "content": "UNIQUE OPERATIONAL EXCLUSION NEEDLE",
                    "agent": "agent:test"
                }
            });
            let result = handler.handle_request("tools/call", &call).unwrap();
            assert_eq!(result["isError"], false);
        }

        let search = handler
            .handle_request(
                "tools/call",
                &json!({
                    "name": "memory_search",
                    "arguments": {"query": "operational exclusion needle"}
                }),
            )
            .unwrap();
        let search_payload: Value =
            serde_json::from_str(search["content"][0]["text"].as_str().unwrap()).unwrap();
        let search_paths: Vec<&str> = search_payload["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["path"].as_str().unwrap())
            .collect();
        assert_eq!(search_paths, vec!["development/ACTIVE"]);

        let pack = handler
            .handle_request(
                "tools/call",
                &json!({
                    "name": "memory_context_pack",
                    "arguments": {"query": "operational exclusion needle"}
                }),
            )
            .unwrap();
        let pack_payload: Value =
            serde_json::from_str(pack["content"][0]["text"].as_str().unwrap()).unwrap();
        let pack_paths: Vec<&str> = pack_payload["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|chunk| chunk["path"].as_str().unwrap())
            .collect();
        assert_eq!(pack_paths, vec!["development/ACTIVE"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_empty_removes_only_confirmed_index_only_namespaces() {
        let (mut handler, dir) = temp_handler();
        let active_write = json!({
            "name": "memory_write",
            "arguments": {
                "path": "active/RECORD",
                "summary": "ACTIVE",
                "content": "KEEP",
                "agent": "agent:test"
            }
        });
        handler.handle_request("tools/call", &active_write).unwrap();

        std::fs::create_dir_all(dir.join("empty/nested")).unwrap();
        std::fs::create_dir_all(dir.join("hidden")).unwrap();
        std::fs::write(dir.join("hidden/.keep"), "keep").unwrap();
        std::fs::create_dir_all(dir.join("linked")).unwrap();
        std::os::unix::fs::symlink(dir.join("active"), dir.join("linked/active_link")).unwrap();
        std::fs::create_dir_all(dir.join("trash/empty")).unwrap();
        regenerate_index(&handler.store, Path::new("")).unwrap();

        let unconfirmed = handler
            .handle_request(
                "tools/call",
                &json!({
                    "name": "memory_prune_empty",
                    "arguments": {"namespace": "", "confirm": false}
                }),
            )
            .unwrap();
        assert_eq!(unconfirmed["isError"], true);
        assert!(dir.join("empty/nested").is_dir());

        let confirmed = handler
            .handle_request(
                "tools/call",
                &json!({
                    "name": "memory_prune_empty",
                    "arguments": {"namespace": "", "confirm": true}
                }),
            )
            .unwrap();
        assert_eq!(confirmed["isError"], false);
        let payload: Value =
            serde_json::from_str(confirmed["content"][0]["text"].as_str().unwrap()).unwrap();
        let pruned: Vec<&str> = payload["pruned_namespaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| path.as_str().unwrap())
            .collect();
        assert_eq!(pruned, vec!["empty", "empty/nested"]);
        assert!(!dir.join("empty").exists());
        assert!(dir.join("active/RECORD").is_file());
        assert!(dir.join("hidden/.keep").is_file());
        assert!(dir.join("linked/active_link").is_symlink());
        assert!(dir.join("trash/empty").is_dir());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_method_returns_json_rpc_error() {
        let (mut handler, dir) = temp_handler();
        let err = handler
            .handle_request("nonexistent/method", &json!({}))
            .unwrap_err();
        assert_eq!(err.0, -32601);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn write_then_read_round_trips_through_tool_calls() {
        let (mut handler, dir) = temp_handler();

        let write_call = json!({
            "name": "memory_write",
            "arguments": {
                "path": "blockchain/security/audit/REENTRANCY",
                "summary": "REENTRANCY AUDIT NOTES",
                "tags": ["security"],
                "content": "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE",
                "agent": "agent:test"
            }
        });
        let write_result = handler.handle_request("tools/call", &write_call).unwrap();
        assert_eq!(write_result["isError"], false);

        let read_call = json!({
            "name": "memory_read",
            "arguments": {"path": "blockchain/security/audit/REENTRANCY"}
        });
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        assert_eq!(read_result["isError"], false);
        let text = read_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["revision"], 1);
        assert!(parsed["content"]
            .as_str()
            .unwrap()
            .contains("ATTACKER RE-ENTERS"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn memory_read_uppercases_tags_without_mutating_storage() {
        let (mut handler, dir) = temp_handler();
        let path = "a/RECORD";
        let write_call = json!({
            "name": "memory_write",
            "arguments": {
                "path": path,
                "summary": "S",
                "tags": ["todo_item"],
                "content": "C",
                "agent": "agent:test"
            }
        });
        let write_result = handler.handle_request("tools/call", &write_call).unwrap();
        assert_eq!(write_result["isError"], false);

        let read_call = json!({
            "name": "memory_read",
            "arguments": {
                "path": path,
                "metadata_only": true
            }
        });
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        assert_eq!(read_result["isError"], false);
        let text = read_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["tags"], json!(["TODO_ITEM"]));

        let stored = handler.store.read_record(Path::new(path)).unwrap();
        assert_eq!(stored.tags, vec!["todo_item".to_string()]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_read_mode_persists_last_read_without_revision_bump() {
        let (mut handler, dir) = temp_handler();
        let path = "a/RECORD";
        let write_call = json!({
            "name": "memory_write",
            "arguments": {
                "path": path,
                "summary": "S",
                "content": "C",
                "agent": "agent:test"
            }
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        for mode in [
            json!({"metadata_only": true}),
            json!({"summary_only": true}),
            json!({}),
        ] {
            let mut arguments = mode.as_object().cloned().unwrap();
            arguments.insert("path".to_string(), json!(path));
            let read_call = json!({
                "name": "memory_read",
                "arguments": arguments,
            });
            let result = handler.handle_request("tools/call", &read_call).unwrap();
            assert_eq!(result["isError"], false);
            let text = result["content"][0]["text"].as_str().unwrap();
            let parsed: Value = serde_json::from_str(text).unwrap();
            assert!(parsed["last_read"].as_str().is_some());
            assert_eq!(parsed["last_read_by"], "agent:mcp");
            assert_eq!(parsed["revision"], 1);

            let stored = handler.store.read_record(Path::new(path)).unwrap();
            assert!(stored.last_read.is_some());
            assert_eq!(stored.last_read_by, "agent:mcp");
            assert_eq!(stored.revision, 1);
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn successful_read_updates_exposed_last_read_and_other_operations_do_not() {
        let (mut handler, dir) = temp_handler();
        let write = |id, path: &str| {
            json!({
                "name": "memory_write",
                "arguments": {
                    "path": path,
                    "summary": format!("RECORD {id}"),
                    "content": format!("CONTENT {id}"),
                    "agent": "agent:test"
                }
            })
        };
        handler
            .handle_request("tools/call", &write(1, "a/FIRST"))
            .unwrap();
        handler
            .handle_request("tools/call", &write(2, "b/SECOND"))
            .unwrap();
        handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_read", "arguments": {"path": "a/FIRST"}}),
            )
            .unwrap();

        let first = handler.tool_memory_initialize().unwrap()["last_read"].clone();
        assert_eq!(first["path"], "a/FIRST");
        assert!(first["timestamp"].as_str().is_some());
        assert_eq!(first["source"], "agent:mcp");

        let failed = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_read", "arguments": {"path": "missing/RECORD"}}),
            )
            .unwrap();
        assert_eq!(failed["isError"], true);
        handler
            .handle_request("tools/call", &write(3, "c/THIRD"))
            .unwrap();
        handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_search", "arguments": {"query": "CONTENT"}}),
            )
            .unwrap();
        assert_eq!(
            handler.tool_memory_initialize().unwrap()["last_read"],
            first
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn newer_read_sequence_cannot_be_regressed_by_older_completion() {
        let mut tracker = LastReadTracker::default();
        let older = tracker.begin_request();
        let newer = tracker.begin_request();
        tracker.complete(newer, "new/RECORD", "2026-07-28T18:00:01Z");
        tracker.complete(older, "old/RECORD", "2026-07-28T18:00:00Z");
        assert_eq!(tracker.as_json()["path"], "new/RECORD");
        assert_eq!(tracker.as_json()["request_sequence"], newer);
    }

    #[test]
    fn duplicate_write_is_rejected() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {
                "path": "a/RECORD",
                "summary": "S",
                "content": "C",
                "agent": "agent:test"
            }
        });
        let first = handler.handle_request("tools/call", &write_call).unwrap();
        assert_eq!(first["isError"], false);
        let second = handler.handle_request("tools/call", &write_call).unwrap();
        assert_eq!(second["isError"], true);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn search_and_context_pack_tools_work_end_to_end() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {
                "path": "a/NEEDLE",
                "summary": "S",
                "content": "A SEARCHABLE NEEDLE IN THE HAYSTACK",
                "agent": "agent:test"
            }
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let search_call = json!({"name": "memory_search", "arguments": {"query": "NEEDLE"}});
        let search_result = handler.handle_request("tools/call", &search_call).unwrap();
        assert_eq!(search_result["isError"], false);
        let text = search_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["hits"][0]["path"], "a/NEEDLE");

        let pack_call = json!({"name": "memory_context_pack", "arguments": {"query": "NEEDLE", "max_tokens": 200}});
        let pack_result = handler.handle_request("tools/call", &pack_call).unwrap();
        assert_eq!(pack_result["isError"], false);
        let pack_text = pack_result["content"][0]["text"].as_str().unwrap();
        let pack_parsed: Value = serde_json::from_str(pack_text).unwrap();
        assert_eq!(pack_parsed["chunks"][0]["path"], "a/NEEDLE");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn append_concatenates_content_and_bumps_revision() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "HELLO", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let append_call = json!({
            "name": "memory_append",
            "arguments": {"path": "a/RECORD", "expected_revision": 1, "text": " WORLD", "agent": "agent:test"}
        });
        let result = handler.handle_request("tools/call", &append_call).unwrap();
        assert_eq!(result["isError"], false);

        let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        let text = read_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "HELLO WORLD");
        assert_eq!(parsed["revision"], 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn update_replaces_content_under_matching_revision() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "tags": ["EXISTING_TAG"], "content": "V1", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let update_call = json!({
            "name": "memory_update",
            "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "V2", "agent": "agent:test"}
        });
        let result = handler.handle_request("tools/call", &update_call).unwrap();
        assert_eq!(result["isError"], false);

        let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        let text = read_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "V2");
        assert_eq!(parsed["revision"], 2);
        assert_eq!(parsed["tags"], json!(["EXISTING_TAG"]));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn update_replaces_tags_under_matching_revision() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "tags": ["EXISTING_TAG"], "content": "V1", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let update_call = json!({
            "name": "memory_update",
            "arguments": {
                "path": "a/RECORD",
                "expected_revision": 1,
                "content": "V2",
                "tags": ["TODO_ITEM"],
                "agent": "agent:test"
            }
        });
        let result = handler.handle_request("tools/call", &update_call).unwrap();
        assert_eq!(result["isError"], false);

        let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        let text = read_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "V2");
        assert_eq!(parsed["revision"], 2);
        assert_eq!(parsed["tags"], json!(["TODO_ITEM"]));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn update_with_stale_revision_reports_conflict_without_overwriting() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "ORIGINAL", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let stale_update = json!({
            "name": "memory_update",
            "arguments": {"path": "a/RECORD", "expected_revision": 99, "content": "CLOBBER", "agent": "agent:test"}
        });
        let result = handler.handle_request("tools/call", &stale_update).unwrap();
        assert_eq!(result["isError"], true);
        let message = result["content"][0]["text"].as_str().unwrap();
        assert!(message.contains("revision conflict"));
        assert!(message.contains("current revision is 1"));

        let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        let text = read_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "ORIGINAL");
        assert_eq!(parsed["revision"], 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delete_then_restore_round_trips_through_tool_calls() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "KEEP ME", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/RECORD"}});
        let delete_result = handler.handle_request("tools/call", &delete_call).unwrap();
        assert_eq!(delete_result["isError"], false);

        let read_missing = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let missing_result = handler.handle_request("tools/call", &read_missing).unwrap();
        assert_eq!(missing_result["isError"], true);

        let read_trashed = json!({"name": "memory_read", "arguments": {"path": "trash/a/RECORD"}});
        let trashed_result = handler.handle_request("tools/call", &read_trashed).unwrap();
        assert_eq!(trashed_result["isError"], false);

        let restore_call = json!({"name": "memory_restore", "arguments": {"path": "a/RECORD"}});
        let restore_result = handler.handle_request("tools/call", &restore_call).unwrap();
        assert_eq!(restore_result["isError"], false);

        let read_restored = handler.handle_request("tools/call", &read_missing).unwrap();
        assert_eq!(read_restored["isError"], false);
        let text = read_restored["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "KEEP ME");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn move_relocates_record_to_new_path() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/OLD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let move_call = json!({
            "name": "memory_move",
            "arguments": {"from_path": "a/OLD", "to_path": "b/NEW"}
        });
        let move_result = handler.handle_request("tools/call", &move_call).unwrap();
        assert_eq!(move_result["isError"], false);

        let read_old = json!({"name": "memory_read", "arguments": {"path": "a/OLD"}});
        assert_eq!(
            handler.handle_request("tools/call", &read_old).unwrap()["isError"],
            true
        );
        let read_new = json!({"name": "memory_read", "arguments": {"path": "b/NEW"}});
        assert_eq!(
            handler.handle_request("tools/call", &read_new).unwrap()["isError"],
            false
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn move_produces_a_journal_entry() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/OLD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let move_call = json!({
            "name": "memory_move",
            "arguments": {"from_path": "a/OLD", "to_path": "b/NEW"}
        });
        handler.handle_request("tools/call", &move_call).unwrap();

        let history_call = json!({"name": "memory_history", "arguments": {"path": "a/OLD"}});
        let result = handler.handle_request("tools/call", &history_call).unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        let entries = parsed["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["operation"], "MOVE");
        assert_eq!(entries[0]["result"], "OK");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delete_missing_record_reports_error() {
        let (mut handler, dir) = temp_handler();
        let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/NOPE"}});
        let result = handler.handle_request("tools/call", &delete_call).unwrap();
        assert_eq!(result["isError"], true);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn purge_without_confirm_is_rejected_and_record_survives() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();
        let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/RECORD"}});
        handler.handle_request("tools/call", &delete_call).unwrap();

        let purge_call = json!({
            "name": "memory_purge",
            "arguments": {"trashed_path": "trash/a/RECORD", "confirm": false}
        });
        let result = handler.handle_request("tools/call", &purge_call).unwrap();
        assert_eq!(result["isError"], true);

        let read_trashed = json!({"name": "memory_read", "arguments": {"path": "trash/a/RECORD"}});
        assert_eq!(
            handler.handle_request("tools/call", &read_trashed).unwrap()["isError"],
            false
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn purge_of_non_trash_path_is_rejected() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let purge_call = json!({
            "name": "memory_purge",
            "arguments": {"trashed_path": "a/RECORD", "confirm": true}
        });
        let result = handler.handle_request("tools/call", &purge_call).unwrap();
        assert_eq!(result["isError"], true);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn purge_with_confirm_permanently_removes_trashed_record() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();
        let delete_call = json!({"name": "memory_delete", "arguments": {"path": "a/RECORD"}});
        handler.handle_request("tools/call", &delete_call).unwrap();

        let purge_call = json!({
            "name": "memory_purge",
            "arguments": {"trashed_path": "trash/a/RECORD", "confirm": true}
        });
        let result = handler.handle_request("tools/call", &purge_call).unwrap();
        assert_eq!(result["isError"], false);

        let read_trashed = json!({"name": "memory_read", "arguments": {"path": "trash/a/RECORD"}});
        assert_eq!(
            handler.handle_request("tools/call", &read_trashed).unwrap()["isError"],
            true
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_reports_no_violations_for_clean_namespace() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let validate_call = json!({"name": "memory_validate", "arguments": {"namespace": "a"}});
        let result = handler
            .handle_request("tools/call", &validate_call)
            .unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["valid"], true);
        assert_eq!(parsed["violations"].as_array().unwrap().len(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_detects_a_malformed_record_file() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        std::fs::write(dir.join("a").join("BROKEN"), "not a valid record").unwrap();

        let validate_call = json!({"name": "memory_validate", "arguments": {"namespace": "a"}});
        let result = handler
            .handle_request("tools/call", &validate_call)
            .unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["valid"], false);
        assert!(!parsed["violations"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reindex_rebuilds_stale_aggregates_and_search_snapshot() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "NEEDLE CONTENT HERE", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let reindex_call = json!({"name": "memory_reindex", "arguments": {"namespace": ""}});
        let result = handler.handle_request("tools/call", &reindex_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["indexed_paths"], 1);
        let search_dir = dir.join("internal").join("search");
        let snapshot = SearchSnapshot::load(&search_dir).unwrap();
        assert_eq!(snapshot.generation, parsed["generation"].as_u64().unwrap());
        assert_eq!(snapshot.index.paths.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stats_reflects_a_fresh_write() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "TWELVE CHARS", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let stats_call = json!({"name": "memory_stats", "arguments": {}});
        let result = handler.handle_request("tools/call", &stats_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["recursive_memory_count"], 1);
        assert_eq!(parsed["recursive_bytes"], "TWELVE CHARS".len());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_returns_empty_entries_not_fabricated_data() {
        let (mut handler, dir) = temp_handler();
        let history_call = json!({"name": "memory_history", "arguments": {"path": "a/RECORD"}});
        let result = handler.handle_request("tools/call", &history_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["entries"].as_array().unwrap().len(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_reflects_a_real_update_via_the_journal() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "V1", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let update_call = json!({
            "name": "memory_update",
            "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "V2", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &update_call).unwrap();

        let history_call = json!({"name": "memory_history", "arguments": {"path": "a/RECORD"}});
        let result = handler.handle_request("tools/call", &history_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        let entries = parsed["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["operation"], "WRITE");
        assert_eq!(entries[0]["new_revision"], 2);
        assert_eq!(entries[0]["result"], "OK");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn leak_audit_detects_a_marker_file_outside_confinement_root_and_ignores_files_inside() {
        let (mut handler, dir) = temp_handler();

        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let outside_dir = std::env::temp_dir().join(format!(
            "mmu_mcp_leak_test_outside_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("LEAKED"), "LAST_READ=NEVER\nTYPE=MEMORY\n").unwrap();

        let audit_call = json!({
            "name": "memory_leak_audit",
            "arguments": {"scan_dirs": [outside_dir.to_string_lossy()]}
        });
        let result = handler.handle_request("tools/call", &audit_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["leak_count"], 1);

        std::fs::remove_dir_all(&outside_dir).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reindex_recovers_stale_abandoned_locks() {
        let (mut handler, dir) = temp_handler();
        let locks_dir = dir.join("internal").join("locks");
        std::fs::create_dir_all(&locks_dir).unwrap();
        std::fs::write(locks_dir.join("STALEHASH"), b"").unwrap();
        let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let file = std::fs::File::open(locks_dir.join("STALEHASH")).unwrap();
        file.set_modified(old_time).unwrap();

        let reindex_call = json!({"name": "memory_reindex", "arguments": {"namespace": ""}});
        let result = handler.handle_request("tools/call", &reindex_call).unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["recovered_abandoned_locks"], 1);
        assert!(!locks_dir.join("STALEHASH").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_at_root_skips_internal_and_unit_directories() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "C", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();
        // Trigger a real write into internal/journal and internal/locks.
        let update_call = json!({
            "name": "memory_update",
            "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "C2", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &update_call).unwrap();

        // Simulate a canonical unit/ tree with a non-UTF8 binary, as the
        // real /master/memory/unit/bin does.
        let unit_bin = dir.join("unit").join("bin");
        std::fs::create_dir_all(&unit_bin).unwrap();
        std::fs::write(
            unit_bin.join("MASTER_MEMORY_UNIT"),
            [0xff, 0xfe, 0x00, 0x01],
        )
        .unwrap();

        let validate_call = json!({"name": "memory_validate", "arguments": {"namespace": ""}});
        let result = handler
            .handle_request("tools/call", &validate_call)
            .unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            parsed["valid"], true,
            "violations: {:?}",
            parsed["violations"]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn newline_delimited_jsonrpc_framing_round_trips() {
        let (mut handler, dir) = temp_handler();
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
        let response = handle_line(&mut handler, &request.to_string()).unwrap();
        let parsed: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(parsed["id"], 1);
        assert_eq!(parsed["result"]["serverInfo"]["name"], SERVER_NAME);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn notification_without_id_produces_no_response() {
        let (mut handler, dir) = temp_handler();
        let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert!(handle_line(&mut handler, &notification.to_string()).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn full_stdio_loop_processes_multiple_lines() {
        let (mut handler, dir) = temp_handler();
        let input = format!(
            "{}\n{}\n",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        );
        let mut output = Vec::new();
        run_stdio_loop(&mut handler, input.as_bytes(), &mut output).unwrap();
        let output_str = String::from_utf8(output).unwrap();
        let lines: Vec<&str> = output_str.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["id"], 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    // ── activity_for_success tests ──────────────────────────────────

    #[test]
    fn activity_read_emits_path() {
        let events = activity_for_success(
            "memory_read",
            &json!({}),
            &json!({"path": "alpha/beta/RECORD"}),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Read);
        assert_eq!(events[0].1, "alpha/beta/RECORD");
    }

    #[test]
    fn activity_search_emits_one_event_for_the_successful_instruction() {
        let events = activity_for_success(
            "memory_search",
            &json!({}),
            &json!({"hits": [
                {"path": "a/ONE"},
                {"path": "b/TWO"}
            ]}),
        );
        assert_eq!(
            events,
            vec![(ActivityEventType::Search, "a/ONE".to_string())]
        );
    }

    #[test]
    fn activity_context_pack_emits_recall_per_chunk() {
        let events = activity_for_success(
            "memory_context_pack",
            &json!({}),
            &json!({
                "chunks": [{"path": "a/ONE"}, {"path": "b/TWO"}]
            }),
        );
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|(t, _)| *t == ActivityEventType::Recall));
    }

    #[test]
    fn activity_write_and_append_emit_write() {
        for name in &["memory_write", "memory_append"] {
            let events = activity_for_success(name, &json!({}), &json!({"path": "demo/REC"}));
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].0, ActivityEventType::Write);
            assert_eq!(events[0].1, "demo/REC");
        }
    }

    #[test]
    fn activity_update_emits_update() {
        let events =
            activity_for_success("memory_update", &json!({}), &json!({"path": "demo/REC"}));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Update);
    }

    #[test]
    fn activity_move_emits_delete_then_write() {
        let events = activity_for_success(
            "memory_move",
            &json!({"from_path": "a/ONE", "to_path": "b/TWO"}),
            &json!({"action": "moved"}),
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], (ActivityEventType::Delete, "a/ONE".to_string()));
        assert_eq!(events[1], (ActivityEventType::Write, "b/TWO".to_string()));
    }

    #[test]
    fn activity_delete_emits_delete() {
        let events =
            activity_for_success("memory_delete", &json!({}), &json!({"path": "gone/REC"}));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Delete);
        assert_eq!(events[0].1, "gone/REC");
    }

    #[test]
    fn activity_purge_strips_trash_prefix() {
        let events = activity_for_success(
            "memory_purge",
            &json!({"trashed_path": "trash/demo/REC"}),
            &json!({"action": "purged"}),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Delete);
        assert_eq!(events[0].1, "demo/REC");
    }

    #[test]
    fn activity_list_and_stats_emit_recall_namespace() {
        for name in &[
            "memory_list",
            "memory_validate",
            "memory_stats",
            "memory_get_index",
            "memory_reindex",
        ] {
            let events = activity_for_success(
                name,
                &json!({"namespace": "blockchain/security"}),
                &json!({}),
            );
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].0, ActivityEventType::Recall);
            assert_eq!(events[0].1, "blockchain/security");
        }
    }

    #[test]
    fn activity_initialize_and_leak_audit_emit_nothing() {
        for name in &["memory_initialize", "memory_leak_audit"] {
            let events = activity_for_success(name, &json!({}), &json!({}));
            assert!(events.is_empty(), "{name} should emit no activity");
        }
    }

    #[test]
    fn activity_unknown_tool_emits_nothing() {
        let events = activity_for_success("unknown_tool", &json!({}), &json!({}));
        assert!(events.is_empty());
    }

    #[test]
    fn activity_history_emits_recall() {
        let events = activity_for_success(
            "memory_history",
            &json!({}),
            &json!({"path": "samples/tui/ORIENTATION"}),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Recall);
        assert_eq!(events[0].1, "samples/tui/ORIENTATION");
    }

    #[test]
    fn activity_restore_emits_write() {
        let events = activity_for_success(
            "memory_restore",
            &json!({}),
            &json!({"path": "restored/REC"}),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, ActivityEventType::Write);
    }

    #[test]
    fn activity_empty_search_still_emits_search_activity() {
        let events = activity_for_success("memory_search", &json!({}), &json!({"hits": []}));
        assert_eq!(events, vec![(ActivityEventType::Search, String::new())]);
    }

    // ── activity_for_start tests ────────────────────────────────────

    #[test]
    fn activity_start_read_emits_path_from_args() {
        let events = activity_for_start("memory_read", &json!({"path": "alpha/beta/RECORD"}));
        assert_eq!(
            events,
            vec![(ActivityEventType::Read, "alpha/beta/RECORD".to_string())]
        );
    }

    #[test]
    fn activity_start_write_and_append_emit_write_from_args() {
        for name in &["memory_write", "memory_append"] {
            let events = activity_for_start(name, &json!({"path": "demo/REC"}));
            assert_eq!(
                events,
                vec![(ActivityEventType::Write, "demo/REC".to_string())]
            );
        }
    }

    #[test]
    fn activity_start_update_emits_update_from_args() {
        let events = activity_for_start("memory_update", &json!({"path": "demo/REC"}));
        assert_eq!(
            events,
            vec![(ActivityEventType::Update, "demo/REC".to_string())]
        );
    }

    #[test]
    fn activity_start_delete_emits_delete_from_args() {
        let events = activity_for_start("memory_delete", &json!({"path": "gone/REC"}));
        assert_eq!(
            events,
            vec![(ActivityEventType::Delete, "gone/REC".to_string())]
        );
    }

    #[test]
    fn activity_start_restore_emits_write_from_args() {
        let events = activity_for_start("memory_restore", &json!({"path": "restored/REC"}));
        assert_eq!(
            events,
            vec![(ActivityEventType::Write, "restored/REC".to_string())]
        );
    }

    #[test]
    fn activity_start_purge_strips_trash_prefix_from_args() {
        let events = activity_for_start("memory_purge", &json!({"trashed_path": "trash/demo/REC"}));
        assert_eq!(
            events,
            vec![(ActivityEventType::Delete, "demo/REC".to_string())]
        );
    }

    #[test]
    fn activity_start_move_emits_delete_then_write_from_args() {
        let events = activity_for_start(
            "memory_move",
            &json!({"from_path": "a/ONE", "to_path": "b/TWO"}),
        );
        assert_eq!(
            events,
            vec![
                (ActivityEventType::Delete, "a/ONE".to_string()),
                (ActivityEventType::Write, "b/TWO".to_string()),
            ]
        );
    }

    #[test]
    fn activity_start_unscoped_tools_emit_nothing() {
        for name in &[
            "memory_search",
            "memory_context_pack",
            "memory_list",
            "memory_get_index",
            "memory_validate",
            "memory_reindex",
            "memory_stats",
            "memory_history",
            "memory_initialize",
            "memory_leak_audit",
            "unknown_tool",
        ] {
            let events = activity_for_start(name, &json!({}));
            assert!(
                events.is_empty(),
                "{name} should not start a lifecycle scope"
            );
        }
    }

    #[test]
    fn mixed_case_content_round_trips_unchanged() {
        let (mut handler, dir) = temp_handler();
        let written = call_payload(
            &mut handler,
            "memory_write",
            json!({"path": "a/RECORD", "summary": "Mixed Summary", "content": "Hello World - Café", "agent": "agent:test"}),
        );
        assert_eq!(written["normalization"]["changed"], false);
        let read = call_payload(&mut handler, "memory_read", json!({"path": "a/RECORD"}));
        assert_eq!(read["content"], "Hello World - Café");
        assert_eq!(read["summary"], "Mixed Summary");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn path_case_is_fixed_and_invalid_names_get_a_suggestion() {
        let (mut handler, dir) = temp_handler();
        let failed = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_write", "arguments": {"path": "Project/Equilibrium/route note", "summary": "S", "content": "Flash cursor fix", "agent": "agent:test", "tags": ["Fix"]}}),
            )
            .unwrap();
        assert_eq!(failed["isError"], true);
        let text = failed["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("suggested_path=project/equilibrium/ROUTE_NOTE"),
            "{text}"
        );
        let written = call_payload(
            &mut handler,
            "memory_write",
            json!({"path": "Project/Equilibrium/Route_Note", "summary": "S", "content": "Flash cursor fix", "agent": "agent:test", "tags": ["Fix"]}),
        );
        assert_eq!(written["path"], "project/equilibrium/ROUTE_NOTE");
        let hits = call_payload(
            &mut handler,
            "memory_search",
            json!({"query": "equilibrium", "namespace_filter": "Project/Equilibrium", "include_content": true, "tag_filter": "FIX"}),
        );
        assert_eq!(hits["hits"][0]["path"], "project/equilibrium/ROUTE_NOTE");
        assert_eq!(hits["hits"][0]["content"], "Flash cursor fix");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn oversized_write_and_append_are_rejected() {
        let (mut handler, dir) = temp_handler();
        let big = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_write", "arguments": {"path": "a/BIG", "summary": "S", "content": "x".repeat(2100), "agent": "agent:test"}}),
            )
            .unwrap();
        assert_eq!(big["isError"], true);
        assert!(big["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("RECORD_TOO_LARGE:"));
        assert!(!dir.join("a/BIG").exists());

        call_payload(
            &mut handler,
            "memory_write",
            json!({"path": "a/NEAR", "summary": "S", "content": "x".repeat(1990), "agent": "agent:test"}),
        );
        let append = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_append", "arguments": {"path": "a/NEAR", "expected_revision": 1, "text": "y".repeat(20), "agent": "agent:test"}}),
            )
            .unwrap();
        assert_eq!(append["isError"], true);
        assert!(append["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("RECORD_TOO_LARGE:"));
        let read = call_payload(
            &mut handler,
            "memory_read",
            json!({"path": "a/NEAR", "metadata_only": true}),
        );
        assert_eq!(read["revision"], 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn write_task_with_last_write(
        handler: &McpHandler,
        path: &str,
        status: &str,
        date: &str,
        days_ago: i64,
    ) {
        let mut record = MemoryRecord::new(
            path.to_string(),
            "agent:test".to_string(),
            "Task".to_string(),
            vec![],
            "Do it".to_string(),
        );
        record.record_type = "TASK".to_string();
        record.status = Some(status.to_string());
        record.date = Some(date.to_string());
        record.last_write = (time::OffsetDateTime::now_utc() - time::Duration::days(days_ago))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        handler
            .store
            .write_record_atomic(Path::new(path), &record)
            .unwrap();
    }

    fn days_ago_date(days: i64) -> String {
        let date = (time::OffsetDateTime::now_utc() - time::Duration::days(days)).date();
        format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            u8::from(date.month()),
            date.day()
        )
    }

    #[test]
    fn task_records_require_fields_and_expire() {
        let (mut handler, dir) = temp_handler();
        let missing = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_write", "arguments": {"path": "todo/NO_DATE", "summary": "S", "content": "C", "agent": "agent:test", "type": "task", "status": "open"}}),
            )
            .unwrap();
        assert_eq!(missing["isError"], true);
        let created = call_payload(
            &mut handler,
            "memory_write",
            json!({"path": "todo/FRESH", "summary": "S", "content": "C", "agent": "agent:test", "type": "task", "status": "Open", "date": days_ago_date(0)}),
        );
        assert_eq!(created["type"], "TASK");

        write_task_with_last_write(&handler, "todo/CLOSED_OLD", "done", "2026-11-01", 8);
        write_task_with_last_write(&handler, "todo/CLOSED_NEW", "done", "2026-11-01", 2);
        write_task_with_last_write(&handler, "todo/OPEN_LATE", "open", &days_ago_date(15), 0);
        write_task_with_last_write(&handler, "todo/OPEN_SOON", "open", &days_ago_date(10), 0);

        let preview = call_payload(
            &mut handler,
            "memory_task_cleanup",
            json!({"dry_run": true}),
        );
        let expired: Vec<(String, String)> = preview["expired"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["path"].as_str().unwrap().to_string(),
                    e["reason"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            expired,
            vec![
                ("todo/CLOSED_OLD".to_string(), "closed_expired".to_string()),
                ("todo/OPEN_LATE".to_string(), "overdue_expired".to_string()),
            ]
        );
        assert_eq!(preview["trashed"], 0);
        assert!(dir.join("todo/CLOSED_OLD").exists());

        let run = call_payload(&mut handler, "memory_task_cleanup", json!({}));
        assert_eq!(run["trashed"], 2);
        assert!(!dir.join("todo/CLOSED_OLD").exists());
        assert!(dir.join("trash/todo/CLOSED_OLD").exists());
        assert!(dir.join("todo/OPEN_SOON").exists());
        let after = call_payload(
            &mut handler,
            "memory_task_cleanup",
            json!({"dry_run": true}),
        );
        assert!(after["expired"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn normalizes_em_dash_content_on_write() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "ALPHA \u{2014} BETA", "agent": "agent:test"}
        });
        let result = handler.handle_request("tools/call", &write_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["normalization"]["literal_u2014_count"], 1);
        let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        let read_text = read_result["content"][0]["text"].as_str().unwrap();
        let read_parsed: Value = serde_json::from_str(read_text).unwrap();
        assert_eq!(read_parsed["content"], "ALPHA - BETA");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn normalizes_update_content_and_bumps_revision() {
        let (mut handler, dir) = temp_handler();
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": "ORIGINAL", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();

        let update_call = json!({
            "name": "memory_update",
            "arguments": {"path": "a/RECORD", "expected_revision": 1, "content": "lowercase not allowed", "agent": "agent:test"}
        });
        let update_result = handler.handle_request("tools/call", &update_call).unwrap();
        assert_eq!(update_result["isError"], false);
        let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let after_result = handler.handle_request("tools/call", &read_call).unwrap();
        let after_text = after_result["content"][0]["text"].as_str().unwrap();
        let after_parsed: Value = serde_json::from_str(after_text).unwrap();
        assert_eq!(after_parsed["revision"], 2);
        assert_eq!(after_parsed["content"], "lowercase not allowed");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn accepted_uppercase_markdown_content_persists_unchanged() {
        let (mut handler, dir) = temp_handler();
        let md = "# HEADING\n\n- ITEM\n\n> QUOTE\n";
        let write_call = json!({
            "name": "memory_write",
            "arguments": {"path": "a/RECORD", "summary": "S", "content": md, "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &write_call).unwrap();
        let read_call = json!({"name": "memory_read", "arguments": {"path": "a/RECORD"}});
        let read_result = handler.handle_request("tools/call", &read_call).unwrap();
        let text = read_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"].as_str().unwrap(), md);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn call_payload(handler: &mut McpHandler, name: &str, arguments: Value) -> Value {
        let result = handler
            .handle_request("tools/call", &json!({"name": name, "arguments": arguments}))
            .unwrap();
        assert_eq!(result["isError"], false, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }
    #[test]
    fn search_sources_transition_with_deterministic_tree_walk_counts() {
        let (mut handler, dir) = temp_handler();
        register_search_tree_walk_root(&dir);
        assert_eq!(search_tree_walk_count(&dir), 0);
        call_payload(
            &mut handler,
            "memory_write",
            json!({"path":"project/RECORD","summary":"CACHE NEEDLE","content":"CACHE NEEDLE CONTENT","agent":"agent:test"}),
        );
        let first = call_payload(
            &mut handler,
            "memory_search",
            json!({"query":"CACHE NEEDLE"}),
        );
        assert_eq!(first["index_source"], "rebuilt");
        assert_eq!(search_tree_walk_count(&dir), 1);
        let second = call_payload(
            &mut handler,
            "memory_search",
            json!({"query":"CACHE NEEDLE"}),
        );
        assert_eq!(second["index_source"], "memory");
        assert_eq!(search_tree_walk_count(&dir), 1);
        let generation = first["index_generation"].clone();
        drop(handler);
        let (mut restarted, _) = (McpHandler::new(&dir).unwrap(), dir.clone());
        assert_eq!(search_tree_walk_count(&dir), 1);
        let persisted = call_payload(
            &mut restarted,
            "memory_search",
            json!({"query":"CACHE NEEDLE"}),
        );
        assert_eq!(persisted["index_source"], "persisted");
        assert_eq!(persisted["index_generation"], generation);
        assert_eq!(search_tree_walk_count(&dir), 1);
        call_payload(
            &mut restarted,
            "memory_write",
            json!({"path":"project/SECOND","summary":"SECOND NEEDLE","content":"SECOND CONTENT","agent":"agent:test"}),
        );
        let incremental = call_payload(
            &mut restarted,
            "memory_search",
            json!({"query":"SECOND NEEDLE"}),
        );
        assert_eq!(incremental["index_source"], "memory");
        assert_eq!(incremental["hits"][0]["path"], "project/SECOND");
        assert_eq!(search_tree_walk_count(&dir), 1);
        unregister_search_tree_walk_root(&dir);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn failed_revision_update_preserves_generation_and_hits() {
        let (mut handler, dir) = temp_handler();
        call_payload(
            &mut handler,
            "memory_write",
            json!({"path":"project/STABLE","summary":"STABLE NEEDLE","content":"STABLE CONTENT","agent":"agent:test"}),
        );
        let before = call_payload(
            &mut handler,
            "memory_search",
            json!({"query":"STABLE NEEDLE"}),
        );
        let failed = handler.handle_request("tools/call", &json!({
            "name":"memory_update",
            "arguments":{"path":"project/STABLE","expected_revision":99,"summary":"CHANGED","content":"CHANGED","agent":"agent:test"}
        })).unwrap();
        assert_eq!(failed["isError"], true);
        let after = call_payload(
            &mut handler,
            "memory_search",
            json!({"query":"STABLE NEEDLE"}),
        );
        assert_eq!(after["index_generation"], before["index_generation"]);
        assert_eq!(after["hits"], before["hits"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
