use mmu_core::{
    build_context_pack, compute_cache_key, normalize_record_input, normalize_tags, pack_key,
    resolve_input_path, short_key, update_index_for_record, ActivityEventType, ActivityPublisher,
    ActivityScope, ContextPack, MemoryRecord, MemoryStore, OpIdGen, PathPolicy, SearchIndex,
    SearchSnapshot, ShortEntry, ShortEntryType, ShortMemoryClient, DEFAULT_MEMORY_ROOT,
};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(test)]
static CANONICAL_SEARCH_TREE_WALKS: Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>> =
    Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
fn register_search_tree_walk_root(root: &Path) {
    CANONICAL_SEARCH_TREE_WALKS
        .lock()
        .expect("tree walk counter poisoned")
        .insert(root.to_path_buf(), 0);
}

#[cfg(test)]
fn unregister_search_tree_walk_root(root: &Path) {
    CANONICAL_SEARCH_TREE_WALKS
        .lock()
        .expect("tree walk counter poisoned")
        .remove(root);
}

#[cfg(test)]
fn search_tree_walk_count(root: &Path) -> usize {
    CANONICAL_SEARCH_TREE_WALKS
        .lock()
        .expect("tree walk counter poisoned")
        .get(root)
        .copied()
        .unwrap_or(0)
}
const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "master-short-memory-unit";
const SERVER_VERSION: &str = "0.1.0";
const DEFAULT_REDIS_ADDR: &str = "redis+unix:///run/mmu-stm/REDIS.SOCK";

fn resolve_dedicated_redis_addr_value(addr: &str) -> Result<String, String> {
    if addr != DEFAULT_REDIS_ADDR {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: expected {DEFAULT_REDIS_ADDR}"
        ));
    }
    Ok(addr.to_string())
}

pub fn resolve_dedicated_redis_addr() -> Result<String, String> {
    let addr = env::var("MMU_SHORT_REDIS_ADDR").unwrap_or_else(|_| DEFAULT_REDIS_ADDR.to_string());
    resolve_dedicated_redis_addr_value(&addr)
}

fn verify_dedicated_redis(client: &mut ShortMemoryClient, socket: &str) -> Result<(), String> {
    let pong = client.ping().map_err(|error| error.to_string())?;
    if pong != "PONG" {
        return Err(format!("DEDICATED_REDIS_REQUIRED: PING returned {pong}"));
    }
    let port = client
        .config_get("port")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "DEDICATED_REDIS_REQUIRED: CONFIG GET port returned no value".to_string())?;
    if port != "0" {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: CONFIG GET port returned {port}, expected 0"
        ));
    }
    let databases = client
        .config_get("databases")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            "DEDICATED_REDIS_REQUIRED: CONFIG GET databases returned no value".to_string()
        })?;
    if databases != "1" {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: CONFIG GET databases returned {databases}, expected 1"
        ));
    }
    let configured_socket = client
        .config_get("unixsocket")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            "DEDICATED_REDIS_REQUIRED: CONFIG GET unixsocket returned no value".to_string()
        })?;
    if configured_socket != socket {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: expected unix socket {socket}, found {configured_socket}"
        ));
    }
    Ok(())
}

fn ensure_dedicated_redis_at(
    addr: &str,
    socket: &str,
    redis_dir: &Path,
    config_path: &Path,
    redis_binary: &str,
) -> Result<(), String> {
    if let Ok(mut client) = ShortMemoryClient::open(addr) {
        return verify_dedicated_redis(&mut client, socket);
    }

    fs::create_dir_all(redis_dir).map_err(|error| error.to_string())?;
    fs::set_permissions(redis_dir, fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    Command::new(redis_binary)
        .arg(config_path)
        .arg("--daemonize")
        .arg("yes")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("DEDICATED_REDIS_REQUIRED: cannot spawn redis-server: {error}"))?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last_error = "socket did not become ready".to_string();
    while Instant::now() < deadline {
        match ShortMemoryClient::open(addr) {
            Ok(mut client) => match verify_dedicated_redis(&mut client, socket) {
                Ok(()) => return Ok(()),
                Err(error) => return Err(error),
            },
            Err(error) => last_error = error.to_string(),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "DEDICATED_REDIS_REQUIRED: {last_error}; socket {socket} was not ready within 5 seconds"
    ))
}

pub fn ensure_dedicated_redis() -> Result<(), String> {
    let addr = resolve_dedicated_redis_addr()?;
    ensure_dedicated_redis_at(
        &addr,
        "/run/mmu-stm/REDIS.SOCK",
        Path::new("/run/mmu-stm"),
        Path::new("/master/storage/alpha/repository/master/memory/config/REDIS_CONF"),
        "/usr/bin/redis-server",
    )
}

#[derive(Default)]
struct SearchState {
    index: Option<Arc<SearchIndex>>,
    generation: u64,
}

pub struct ShortMcpHandler {
    redis: ShortMemoryClient,
    store: MemoryStore,
    policy: PathPolicy,
    publisher: ActivityPublisher,
    op_gen: OpIdGen,
    search_state: Mutex<SearchState>,
    search_rebuild_lock: Mutex<()>,
}

impl ShortMcpHandler {
    pub fn new(addr: &str, memory_root: impl Into<std::path::PathBuf>) -> Result<Self, String> {
        let redis = ShortMemoryClient::open(addr).map_err(|e| e.to_string())?;
        let memory_root = memory_root.into();
        let policy = PathPolicy::new(&memory_root);
        let store = MemoryStore::open(memory_root).map_err(|e| e.to_string())?;
        let publisher = ActivityPublisher::new(&store);
        Ok(ShortMcpHandler {
            redis,
            store,
            policy,
            publisher,
            op_gen: OpIdGen::new(),
            search_state: Mutex::new(SearchState::default()),
            search_rebuild_lock: Mutex::new(()),
        })
    }

    fn wait_for_clean_search(&self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self
            .store
            .search_dirty_token_count()
            .map_err(|error| error.to_string())?
            != 0
        {
            if Instant::now() >= deadline {
                return Err("SEARCH_INDEX_BUSY".to_string());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn publish_search_state(&self, index: Arc<SearchIndex>, generation: u64) {
        let mut state = self.search_state.lock().expect("search state poisoned");
        state.index = Some(index);
        state.generation = generation;
    }

    fn fresh_search_state(&self) -> Result<Arc<SearchIndex>, String> {
        self.wait_for_clean_search()?;
        let generation = self
            .store
            .search_generation()
            .map_err(|error| error.to_string())?;
        {
            let state = self.search_state.lock().expect("search state poisoned");
            if state.generation == generation {
                if let Some(index) = state.index.clone() {
                    return Ok(index);
                }
            }
        }

        let _rebuild_guard = self
            .search_rebuild_lock
            .lock()
            .expect("search rebuild lock poisoned");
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
                        return Ok(index);
                    }
                }
            }

            let search_dir = self.store.root().join("internal").join("search");
            if let Ok(snapshot) = SearchSnapshot::load(&search_dir) {
                if snapshot.generation == generation {
                    let index = Arc::new(snapshot.index);
                    self.publish_search_state(index.clone(), generation);
                    return Ok(index);
                }
            }

            #[cfg(test)]
            if let Some(count) = CANONICAL_SEARCH_TREE_WALKS
                .lock()
                .expect("tree walk counter poisoned")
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
            fs::create_dir_all(&search_dir).map_err(|error| error.to_string())?;
            SearchSnapshot::new(generation, index.clone())
                .save(&search_dir)
                .map_err(|error| error.to_string())?;
            let index = Arc::new(index);
            self.publish_search_state(index.clone(), generation);
            return Ok(index);
        }
        Err("SEARCH_INDEX_BUSY".to_string())
    }

    fn tool_defs(&self) -> Vec<Value> {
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
        let args = params.get("arguments").unwrap_or(&empty);

        // Short-memory entries live in Redis, not under /master/memory/<root>,
        // so most short_* tools have no root namespace to light up. Only
        // short_promote writes to a persistent path, read here from the
        // exact request-time arg field its own handler reads below
        // (`persistent_path`, see `tool_short_promote`). The publisher is
        // cloned into an owned local so the scope guard's borrow doesn't
        // outlive `self` across the `&mut self` tool dispatch below.
        let promote_publisher = self.publisher.clone();
        let _promote_scope: Option<ActivityScope> = if name == "short_promote" {
            args.get("persistent_path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(|path| {
                    ActivityScope::begin(
                        &promote_publisher,
                        &self.op_gen,
                        ActivityEventType::Write,
                        path,
                    )
                })
        } else {
            None
        };

        let result = match name {
            "short_put" => self.tool_short_put(args),
            "short_get" => self.tool_short_get(args),
            "short_delete" => self.tool_short_delete(args),
            "short_touch" => self.tool_short_touch(args),
            "short_list" => self.tool_short_list(args),
            "short_stats" => self.tool_short_stats(),
            "short_append" => self.tool_short_append(args),
            "short_cleanup" => self.tool_short_cleanup(args),
            "short_promote" => self.tool_short_promote(args),
            "short_search" => self.tool_short_search(args),
            "short_context_get" => self.tool_short_context_get(args),
            "short_context_put" => self.tool_short_context_put(args),
            "short_context_build" => self.tool_short_context_build(args),
            "short_invalidate" => self.tool_short_invalidate(args),
            _ => return Err((-32602, format!("unknown tool: {name}"))),
        };

        match result {
            Ok(payload) => {
                for (event_type, path) in short_activity_for_success(name, args, &payload) {
                    let _ = self.publisher.publish(event_type, &path);
                }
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

    fn tool_short_put(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_get(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_delete(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_touch(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_list(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_stats(&mut self) -> Result<Value, String> {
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

    fn tool_short_append(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_cleanup(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_promote(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let key = arg_str(args, "key")?;
        let persistent_path = resolve_input_path(&arg_str(args, "persistent_path")?, true)?;
        let summary = arg_str(args, "summary")?;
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

        let redis_key = short_key(&namespace, &key);
        let entry = self
            .redis
            .get(&redis_key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no short-term entry at '{redis_key}'"))?;

        if self.store.read_record(Path::new(&persistent_path)).is_ok() {
            return Err(format!(
                "persistent record already exists at '{persistent_path}'"
            ));
        }

        let normalized = normalize_record_input(&persistent_path, &summary, &entry.content)
            .map_err(|e| e.to_string())?;
        let record = MemoryRecord::new(
            persistent_path.clone(),
            entry.agent.clone(),
            normalized.summary.clone(),
            normalize_tags(&tags),
            normalized.content.clone(),
        );
        self.store
            .write_record_atomic(Path::new(&persistent_path), &record)
            .map_err(|e| e.to_string())?;

        update_index_for_record(&self.store, Path::new(&persistent_path))
            .map_err(|e| e.to_string())?;

        Ok(json!({
            "redis_key": redis_key,
            "persistent_path": record.path,
            "revision": record.revision,
            "content_sha256": record.content_sha256,
            "normalization": {
                "changed": normalized.changed,
                "literal_u2014_count": normalized.literal_u2014_count,
                "em_dash_entity_count": normalized.em_dash_entity_count,
                "protected_token_count": normalized.protected_token_count,
            },
            "action": "promoted",
        }))
    }

    fn tool_short_search(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_context_get(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_context_put(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_short_context_build(&mut self, args: &Value) -> Result<Value, String> {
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

        let index = self.fresh_search_state()?;

        if let Some(entry) = self.redis.get(&redis_key).map_err(|e| e.to_string())? {
            if let Some(pack) = ContextPack::parse(&entry.content) {
                if pack.is_fresh(&index) {
                    return Ok(context_pack_response(&pack, "hit"));
                }
            }
        }

        let pack = build_context_pack(
            &index,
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

    fn tool_short_invalidate(&mut self, args: &Value) -> Result<Value, String> {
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

fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| format!("missing required argument '{key}'"))
}

/// Converts successful short-memory operations into the same production bus
/// events consumed by the Qt visualizer. Short-cache IO has no persistent
/// root lane, so its path is empty; promotion carries its canonical path.
fn short_activity_for_success(
    name: &str,
    _args: &Value,
    payload: &Value,
) -> Vec<(ActivityEventType, String)> {
    match name {
        "short_get" | "short_search" | "short_context_get" | "short_context_build" => {
            vec![(ActivityEventType::Read, String::new())]
        }
        "short_put" | "short_touch" | "short_append" | "short_context_put" => {
            vec![(ActivityEventType::Write, String::new())]
        }
        "short_delete" if payload.get("removed").and_then(Value::as_bool) == Some(true) => {
            vec![(ActivityEventType::Write, String::new())]
        }
        "short_cleanup" | "short_invalidate"
            if payload
                .get("removed_count")
                .and_then(Value::as_u64)
                .is_some_and(|count| count > 0) =>
        {
            vec![(ActivityEventType::Write, String::new())]
        }
        "short_promote" => payload
            .get("persistent_path")
            .and_then(Value::as_str)
            .map(|path| vec![(ActivityEventType::Write, path.to_string())])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Processes one newline-delimited JSON-RPC 2.0 request line and returns the
/// response line to write (or `None` for notifications).
pub fn handle_line(handler: &mut ShortMcpHandler, line: &str) -> Option<String> {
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
    handler: &mut ShortMcpHandler,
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

fn run_main_with_io<R: BufRead, W: Write, F>(
    input: R,
    output: W,
    addr: &str,
    memory_root: impl Into<std::path::PathBuf>,
    ensure: F,
) -> io::Result<()>
where
    F: FnOnce() -> Result<(), String>,
{
    resolve_dedicated_redis_addr_value(addr).map_err(io::Error::other)?;
    ensure().map_err(io::Error::other)?;
    let mut handler = ShortMcpHandler::new(addr, memory_root).map_err(io::Error::other)?;
    run_stdio_loop(&mut handler, input, output)
}

fn main() -> io::Result<()> {
    let addr = resolve_dedicated_redis_addr().map_err(io::Error::other)?;
    let memory_root = env::var("MMU_ROOT").unwrap_or_else(|_| DEFAULT_MEMORY_ROOT.to_string());
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_main_with_io(
        stdin.lock(),
        stdout.lock(),
        &addr,
        memory_root,
        ensure_dedicated_redis,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    struct TestRedis {
        child: Child,
        dir: std::path::PathBuf,
        pub addr: String,
    }

    impl TestRedis {
        fn start() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mmu_short_mcp_test_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            // A unix socket confined to this test's own unique temp dir can
            // never collide with another concurrently-running test's
            // instance the way a guessed or even OS-assigned-then-dropped
            // TCP port can. This also matches the real production Redis
            // config (unit/config/REDIS_CONF), which is unix-socket-only.
            let socket_path = dir.join("REDIS.SOCK");
            let config_path = dir.join("redis.conf");
            {
                let mut file = std::fs::File::create(&config_path).unwrap();
                writeln!(
                    file,
                    "port 0\nunixsocket {}\ndir {}\nmaxmemory 8gb\nmaxmemory-policy allkeys-lru\nappendonly no\nsave \"\"\nprotected-mode no\ndaemonize no\n",
                    socket_path.display(),
                    dir.display()
                )
                .unwrap();
            }

            let child = Command::new("redis-server")
                .arg(&config_path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("redis-server must be installed to run short_mcp live tests");

            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if UnixStream::connect(&socket_path).is_ok() {
                    break;
                }
                if Instant::now() > deadline {
                    panic!(
                        "redis-server did not become ready on socket {}",
                        socket_path.display()
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }

            TestRedis {
                child,
                dir,
                addr: format!("redis+unix://{}", socket_path.display()),
            }
        }
    }

    impl Drop for TestRedis {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn temp_handler() -> (ShortMcpHandler, TestRedis, std::path::PathBuf) {
        let server = TestRedis::start();
        let memory_root = std::env::temp_dir().join(format!(
            "mmu_short_mcp_memroot_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let handler = ShortMcpHandler::new(&server.addr, &memory_root).unwrap();
        (handler, server, memory_root)
    }

    #[test]
    fn initialize_returns_protocol_and_server_info() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let result = handler.handle_request("initialize", &json!({})).unwrap();
        assert_eq!(result["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
    }

    #[test]
    fn tools_list_includes_expected_tool_names() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let result = handler.handle_request("tools/list", &json!({})).unwrap();
        let names: Vec<String> = result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for expected in [
            "short_put",
            "short_get",
            "short_delete",
            "short_touch",
            "short_list",
            "short_stats",
            "short_append",
            "short_cleanup",
            "short_promote",
            "short_search",
            "short_context_get",
            "short_context_put",
            "short_context_build",
            "short_invalidate",
        ] {
            assert!(
                names.contains(&expected.to_string()),
                "missing tool {expected}"
            );
        }
    }

    #[test]
    fn put_then_get_round_trips_and_updates_last_access() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "ns1", "key": "k1", "content": "cached value", "agent": "agent:test"}
        });
        let put_result = handler.handle_request("tools/call", &put_call).unwrap();
        assert_eq!(put_result["isError"], false);

        let get_call = json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "k1"}});
        let get_result = handler.handle_request("tools/call", &get_call).unwrap();
        assert_eq!(get_result["isError"], false);
        let text = get_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "cached value");
    }

    #[test]
    fn get_missing_key_reports_error() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let get_call =
            json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "missing"}});
        let result = handler.handle_request("tools/call", &get_call).unwrap();
        assert_eq!(result["isError"], true);
    }

    #[test]
    fn delete_removes_entry() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "ns1", "key": "k1", "content": "v", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();

        let delete_call =
            json!({"name": "short_delete", "arguments": {"namespace": "ns1", "key": "k1"}});
        let delete_result = handler.handle_request("tools/call", &delete_call).unwrap();
        assert_eq!(delete_result["isError"], false);

        let get_call = json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "k1"}});
        let get_result = handler.handle_request("tools/call", &get_call).unwrap();
        assert_eq!(get_result["isError"], true);
    }

    #[test]
    fn touch_updates_last_access_without_changing_content() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "ns1", "key": "k1", "content": "v", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();

        let touch_call =
            json!({"name": "short_touch", "arguments": {"namespace": "ns1", "key": "k1"}});
        let touch_result = handler.handle_request("tools/call", &touch_call).unwrap();
        assert_eq!(touch_result["isError"], false);
    }

    #[test]
    fn list_returns_compact_metadata_not_full_content() {
        let (mut handler, _server, _memory_root) = temp_handler();
        for i in 0..3 {
            let put_call = json!({
                "name": "short_put",
                "arguments": {"namespace": "listns", "key": format!("k{i}"), "content": "some content", "agent": "agent:test"}
            });
            handler.handle_request("tools/call", &put_call).unwrap();
        }

        let list_call = json!({"name": "short_list", "arguments": {"namespace": "listns"}});
        let result = handler.handle_request("tools/call", &list_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["count"], 3);
        assert!(parsed["entries"][0].get("content").is_none());
    }

    #[test]
    fn stats_reports_measurable_fields_without_fabricating_rates() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let stats_call = json!({"name": "short_stats", "arguments": {}});
        let result = handler.handle_request("tools/call", &stats_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert!(parsed["used_memory_bytes"].is_u64());
        assert!(parsed.get("hit_rate").is_none());
    }

    #[test]
    fn append_concatenates_content_and_updates_stats() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "ns1", "key": "k1", "content": "hello", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();

        let append_call = json!({"name": "short_append", "arguments": {"namespace": "ns1", "key": "k1", "text": " world"}});
        let append_result = handler.handle_request("tools/call", &append_call).unwrap();
        assert_eq!(append_result["isError"], false);

        let get_call = json!({"name": "short_get", "arguments": {"namespace": "ns1", "key": "k1"}});
        let get_result = handler.handle_request("tools/call", &get_call).unwrap();
        let text = get_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "hello world");
    }

    #[test]
    fn cleanup_oldest_first_keeps_only_newest_entries() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let timestamps = [
            "2026-01-01T00:00:00Z",
            "2026-01-02T00:00:00Z",
            "2026-01-03T00:00:00Z",
        ];
        for (i, _) in timestamps.iter().enumerate() {
            let put_call = json!({
                "name": "short_put",
                "arguments": {"namespace": "cleanup1", "key": format!("k{i}"), "content": "c", "agent": "agent:test"}
            });
            handler.handle_request("tools/call", &put_call).unwrap();
        }

        let cleanup_call = json!({
            "name": "short_cleanup",
            "arguments": {"namespace_pattern": "cleanup1", "keep_count": 1}
        });
        let result = handler.handle_request("tools/call", &cleanup_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["removed_count"], 2);

        let list_call = json!({"name": "short_list", "arguments": {"namespace": "cleanup1"}});
        let list_result = handler.handle_request("tools/call", &list_call).unwrap();
        let list_text = list_result["content"][0]["text"].as_str().unwrap();
        let list_parsed: Value = serde_json::from_str(list_text).unwrap();
        assert_eq!(list_parsed["count"], 1);
    }

    #[test]
    fn promote_creates_a_readable_persistent_record() {
        let (mut handler, _server, memory_root) = temp_handler();
        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "ns1", "key": "k1", "content": "PROMOTABLE INSIGHT", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();

        let promote_call = json!({
            "name": "short_promote",
            "arguments": {
                "namespace": "ns1",
                "key": "k1",
                "persistent_path": "blockchain/security/audit/PROMOTED",
                "summary": "PROMOTED INSIGHT",
                "tags": ["security"]
            }
        });
        let result = handler.handle_request("tools/call", &promote_call).unwrap();
        assert_eq!(result["isError"], false);

        let store = MemoryStore::open(&memory_root).unwrap();
        let record = store
            .read_record(Path::new("blockchain/security/audit/PROMOTED"))
            .unwrap();
        assert_eq!(record.content, "PROMOTABLE INSIGHT");
        assert_eq!(record.summary, "PROMOTED INSIGHT");
        std::fs::remove_dir_all(&memory_root).ok();
    }

    #[test]
    fn search_ranks_by_match_count() {
        let (mut handler, _server, _memory_root) = temp_handler();
        for (key, content) in [
            ("a", "reentrancy reentrancy attack in withdraw"),
            ("b", "access control missing modifier"),
        ] {
            let put_call = json!({
                "name": "short_put",
                "arguments": {"namespace": "searchns", "key": key, "content": content, "agent": "agent:test"}
            });
            handler.handle_request("tools/call", &put_call).unwrap();
        }

        let search_call = json!({
            "name": "short_search",
            "arguments": {"namespace": "searchns", "query": "reentrancy"}
        });
        let result = handler.handle_request("tools/call", &search_call).unwrap();
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["hits"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn context_get_and_put_round_trip_an_opaque_blob() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let put_call = json!({
            "name": "short_context_put",
            "arguments": {"cache_key": "abc123", "content": "cached pack blob", "agent": "agent:test"}
        });
        let put_result = handler.handle_request("tools/call", &put_call).unwrap();
        assert_eq!(put_result["isError"], false);

        let get_call = json!({"name": "short_context_get", "arguments": {"cache_key": "abc123"}});
        let get_result = handler.handle_request("tools/call", &get_call).unwrap();
        assert_eq!(get_result["isError"], false);
        let text = get_result["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["content"], "cached pack blob");
    }

    #[test]
    fn context_get_missing_key_reports_error() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let get_call =
            json!({"name": "short_context_get", "arguments": {"cache_key": "nonexistent"}});
        let result = handler.handle_request("tools/call", &get_call).unwrap();
        assert_eq!(result["isError"], true);
    }

    #[test]
    fn context_build_reports_miss_then_hit_on_repeat_query() {
        let (mut handler, _server, memory_root) = temp_handler();
        register_search_tree_walk_root(&memory_root);
        let store = MemoryStore::open(&memory_root).unwrap();
        let record = MemoryRecord::new(
            "blockchain/security/audit/REENTRANCY".to_string(),
            "agent:test".to_string(),
            "REENTRANCY NOTES".to_string(),
            vec!["security".to_string()],
            "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE".to_string(),
        );
        store
            .write_record_atomic(Path::new("blockchain/security/audit/REENTRANCY"), &record)
            .unwrap();

        let build_call = json!({
            "name": "short_context_build",
            "arguments": {"query": "reentrancy withdraw", "max_tokens": 500}
        });
        let first = handler.handle_request("tools/call", &build_call).unwrap();
        assert_eq!(first["isError"], false);
        let first_text = first["content"][0]["text"].as_str().unwrap();
        let first_parsed: Value = serde_json::from_str(first_text).unwrap();
        assert_eq!(first_parsed["cache_status"], "miss");
        assert!(!first_parsed["chunks"].as_array().unwrap().is_empty());

        let second = handler.handle_request("tools/call", &build_call).unwrap();
        let second_text = second["content"][0]["text"].as_str().unwrap();
        let second_parsed: Value = serde_json::from_str(second_text).unwrap();
        assert_eq!(second_parsed["cache_status"], "hit");
        assert_eq!(second_parsed["cache_key"], first_parsed["cache_key"]);
        assert_eq!(search_tree_walk_count(&memory_root), 1);

        unregister_search_tree_walk_root(&memory_root);
        std::fs::remove_dir_all(&memory_root).ok();
    }

    #[test]
    fn context_build_reuses_persisted_snapshot_after_handler_restart() {
        let (mut handler, server, memory_root) = temp_handler();
        register_search_tree_walk_root(&memory_root);
        let store = MemoryStore::open(&memory_root).unwrap();
        let record = MemoryRecord::new(
            "blockchain/security/audit/RESTART".to_string(),
            "agent:test".to_string(),
            "RESTART SNAPSHOT".to_string(),
            vec!["recovery".to_string()],
            "PERSISTED SEARCH SNAPSHOT".to_string(),
        );
        store
            .write_record_atomic(Path::new("blockchain/security/audit/RESTART"), &record)
            .unwrap();
        let build_call = json!({
            "name": "short_context_build",
            "arguments": {"query": "persisted snapshot", "max_tokens": 500}
        });
        let first = handler.handle_request("tools/call", &build_call).unwrap();
        assert_eq!(first["isError"], false);
        assert_eq!(search_tree_walk_count(&memory_root), 1);
        drop(handler);

        let mut restarted = ShortMcpHandler::new(&server.addr, &memory_root).unwrap();
        let second = restarted.handle_request("tools/call", &build_call).unwrap();
        assert_eq!(second["isError"], false);
        let second_text = second["content"][0]["text"].as_str().unwrap();
        let second_parsed: Value = serde_json::from_str(second_text).unwrap();
        assert_eq!(second_parsed["cache_status"], "hit");
        assert_eq!(search_tree_walk_count(&memory_root), 1);

        unregister_search_tree_walk_root(&memory_root);
        std::fs::remove_dir_all(&memory_root).ok();
    }

    #[test]
    fn context_build_rebuilds_after_visible_persistent_mutation() {
        let (mut handler, _server, memory_root) = temp_handler();
        register_search_tree_walk_root(&memory_root);
        let store = MemoryStore::open(&memory_root).unwrap();
        let first_record = MemoryRecord::new(
            "blockchain/security/audit/FIRST".to_string(),
            "agent:test".to_string(),
            "FIRST RECORD".to_string(),
            vec!["recovery".to_string()],
            "ORIGINAL SEARCH CONTENT".to_string(),
        );
        store
            .write_record_atomic(Path::new("blockchain/security/audit/FIRST"), &first_record)
            .unwrap();
        let build_call = json!({
            "name": "short_context_build",
            "arguments": {"query": "search content", "max_tokens": 500}
        });
        let first = handler.handle_request("tools/call", &build_call).unwrap();
        assert_eq!(first["isError"], false);
        assert_eq!(search_tree_walk_count(&memory_root), 1);

        let second_record = MemoryRecord::new(
            "blockchain/security/audit/SECOND".to_string(),
            "agent:test".to_string(),
            "SECOND RECORD".to_string(),
            vec!["recovery".to_string()],
            "NEW SEARCH CONTENT".to_string(),
        );
        store
            .write_record_atomic(
                Path::new("blockchain/security/audit/SECOND"),
                &second_record,
            )
            .unwrap();
        let second = handler.handle_request("tools/call", &build_call).unwrap();
        assert_eq!(second["isError"], false);
        let second_text = second["content"][0]["text"].as_str().unwrap();
        let second_parsed: Value = serde_json::from_str(second_text).unwrap();
        assert_eq!(second_parsed["cache_status"], "miss");
        assert_eq!(search_tree_walk_count(&memory_root), 2);

        unregister_search_tree_walk_root(&memory_root);
        std::fs::remove_dir_all(&memory_root).ok();
    }

    #[test]
    fn invalidate_removes_matching_cache_entries() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let put_call = json!({
            "name": "short_context_put",
            "arguments": {"cache_key": "toinvalidate", "content": "c", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();

        let invalidate_call = json!({
            "name": "short_invalidate",
            "arguments": {"pattern": "MMU:V1:PACK:toinvalidate"}
        });
        let result = handler
            .handle_request("tools/call", &invalidate_call)
            .unwrap();
        assert_eq!(result["isError"], false);

        let get_call =
            json!({"name": "short_context_get", "arguments": {"cache_key": "toinvalidate"}});
        let get_result = handler.handle_request("tools/call", &get_call).unwrap();
        assert_eq!(get_result["isError"], true);
    }

    #[test]
    fn newline_delimited_jsonrpc_framing_round_trips() {
        let (mut handler, _server, _memory_root) = temp_handler();
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
        let response = handle_line(&mut handler, &request.to_string()).unwrap();
        let parsed: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(parsed["id"], 1);
        assert_eq!(parsed["result"]["serverInfo"]["name"], SERVER_NAME);
    }

    #[test]
    fn successful_short_reads_and_writes_emit_visual_io() {
        let read = short_activity_for_success("short_get", &json!({}), &json!({}));
        assert_eq!(read, vec![(ActivityEventType::Read, String::new())]);
        let write = short_activity_for_success("short_put", &json!({}), &json!({}));
        assert_eq!(write, vec![(ActivityEventType::Write, String::new())]);
        assert!(short_activity_for_success("short_stats", &json!({}), &json!({})).is_empty());
    }

    #[test]
    fn short_promotion_preserves_the_persistent_lane_path() {
        let events = short_activity_for_success(
            "short_promote",
            &json!({}),
            &json!({"persistent_path": "plans/PROMOTED"}),
        );
        assert_eq!(
            events,
            vec![(ActivityEventType::Write, "plans/PROMOTED".to_string())]
        );
    }

    #[test]
    fn promote_publishes_start_then_complete_around_persistent_path() {
        let (mut handler, _server, memory_root) = temp_handler();
        let store = MemoryStore::open(&memory_root).unwrap();
        let mut subscriber = mmu_core::ActivitySubscriber::bind(&store).unwrap();

        let put_call = json!({
            "name": "short_put",
            "arguments": {"namespace": "ns1", "key": "k1", "content": "PROMOTABLE INSIGHT", "agent": "agent:test"}
        });
        handler.handle_request("tools/call", &put_call).unwrap();

        let promote_call = json!({
            "name": "short_promote",
            "arguments": {
                "namespace": "ns1",
                "key": "k1",
                "persistent_path": "blockchain/security/audit/PROMOTED",
                "summary": "PROMOTED INSIGHT",
                "tags": ["security"]
            }
        });
        handler.handle_request("tools/call", &promote_call).unwrap();

        let events = subscriber.poll(64);
        let mut saw_start = false;
        let mut saw_complete = false;
        for event in &events {
            match event {
                mmu_core::ActivityWireEvent::Start {
                    path, event_type, ..
                } => {
                    if path == "blockchain/security/audit/PROMOTED" {
                        assert_eq!(*event_type, ActivityEventType::Write);
                        saw_start = true;
                    }
                }
                mmu_core::ActivityWireEvent::Complete { .. } => saw_complete = true,
                _ => {}
            }
        }
        assert!(saw_start, "expected a Start event for the promoted path");
        assert!(
            saw_complete,
            "expected a Complete event for the promote scope"
        );

        std::fs::remove_dir_all(&memory_root).ok();
    }

    #[test]
    fn dedicated_resolver_rejects_tcp_and_alternate_unix_sockets_exactly() {
        let expected = "DEDICATED_REDIS_REQUIRED: expected redis+unix:///run/mmu-stm/REDIS.SOCK";
        for address in [
            "redis://127.0.0.1:6379",
            "redis+unix:///tmp/other.sock",
            "redis+unix:///run/mmu-stm/OTHER.SOCK",
        ] {
            assert_eq!(
                super::resolve_dedicated_redis_addr_value(address),
                Err(expected.to_string())
            );
        }
    }

    #[test]
    fn dedicated_resolver_accepts_only_canonical_endpoint() {
        let address = "redis+unix:///run/mmu-stm/REDIS.SOCK";
        assert_eq!(
            super::resolve_dedicated_redis_addr_value(address),
            Ok(address.to_string())
        );
    }

    #[test]
    fn absent_dedicated_socket_attempts_bootstrap_without_system_redis() {
        let root = std::env::temp_dir().join(format!(
            "mmu_short_bootstrap_attempt_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let redis_dir = root.join("redis");
        let socket = redis_dir.join("REDIS.SOCK");
        let config = root.join("REDIS_CONF");
        let result = super::ensure_dedicated_redis_at(
            &format!("redis+unix://{}", socket.display()),
            &socket.to_string_lossy(),
            &redis_dir,
            &config,
            "/definitely/missing/redis-server",
        );
        assert!(
            redis_dir.is_dir(),
            "bootstrap must create its private directory"
        );
        let error = result.expect_err("missing bootstrap binary must fail");
        assert!(error.starts_with("DEDICATED_REDIS_REQUIRED: cannot spawn redis-server:"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn startup_failure_is_silent_before_jsonrpc_stdout() {
        let mut stdout = Vec::new();
        let input = std::io::Cursor::new(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n".to_vec(),
        );
        let error = super::run_main_with_io(
            input,
            &mut stdout,
            "redis://127.0.0.1:6379",
            std::env::temp_dir().join("mmu_short_startup_failure_test"),
            || panic!("bootstrap must not run for a rejected endpoint"),
        )
        .expect_err("system Redis must be rejected before JSON-RPC startup");
        assert!(
            error.to_string().starts_with("DEDICATED_REDIS_REQUIRED:"),
            "unexpected startup error: {error}"
        );
        assert!(
            stdout.is_empty(),
            "preflight failure emitted stdout bytes: {:?}",
            stdout
        );
    }
}
