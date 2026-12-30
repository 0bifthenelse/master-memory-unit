use mmu_core::{
    ActivityEventType, ActivityPublisher, ActivityScope, MemoryStore, OpIdGen, PathPolicy,
    SearchIndex, SearchSnapshot, ShortMemoryClient, DEFAULT_MEMORY_ROOT,
};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(test)]
use std::path::Path;

mod context_packs;
mod dedicated;
mod entries;
mod promoting;
mod tool_defs;

#[cfg(test)]
mod tests;

use dedicated::{
    ensure_dedicated_redis, resolve_dedicated_redis_addr, resolve_dedicated_redis_addr_value,
};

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
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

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
}

impl ShortMcpHandler {
    pub fn handle_request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION}
            })),
            "tools/list" => Ok(json!({"tools": tool_defs::tool_defs()})),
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
    mmu_core::rpc::serve_stdio(input, output, &mut |method, params| {
        handler.handle_request(method, params)
    })
}

fn main() -> io::Result<()> {
    if mmu_core::rpc::print_version(SERVER_NAME, SERVER_VERSION) {
        return Ok(());
    }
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
