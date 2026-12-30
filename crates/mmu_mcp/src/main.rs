//! `master-memory-unit` MCP server: handler state, JSON-RPC dispatch and entry point.
mod activity_events;
mod arguments;
mod changes;
mod duplicates;
mod last_read;
mod maintenance;
mod moving;
mod normalizing;
mod reading;
mod searching;
mod tasks;
mod tool_defs;
mod writing;

#[cfg(test)]
mod tests;

use crate::activity_events::activity_for_start;
use crate::arguments::canonicalize_path_args;
use crate::last_read::LastReadTracker;
use mmu_core::rpc::serve_stdio;
use mmu_core::{ActivityPublisher, ActivityScope, MemoryStore, OpIdGen, PathPolicy, SearchCache};
use serde_json::{json, Value};
use std::env;
use std::io;
use std::path::PathBuf;
use std::time::Instant;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "master-memory-unit";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct McpHandler {
    store: MemoryStore,
    policy: PathPolicy,
    publisher: ActivityPublisher,
    op_gen: OpIdGen,
    last_read: LastReadTracker,
    search: SearchCache,
    next_cleanup_check: Option<Instant>,
}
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
            search: SearchCache::default(),
            next_cleanup_check: None,
        })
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
        // The scopes borrow a copy, because the tools below change the handler.
        let publisher = self.publisher.clone();
        let _scopes: Vec<ActivityScope> = start_paths
            .iter()
            .map(|(event_type, path)| {
                ActivityScope::begin(&publisher, &self.op_gen, *event_type, path)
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
            "memory_changes" => self.tool_memory_changes(args),
            "memory_agenda" => self.tool_memory_agenda(args),
            "memory_duplicates" => self.tool_memory_duplicates(args),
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
}

fn main() -> io::Result<()> {
    if mmu_core::rpc::print_version(SERVER_NAME, SERVER_VERSION) {
        return Ok(());
    }
    let root = mmu_core::memory_root();
    let mut handler = match McpHandler::new(&root) {
        Ok(handler) => handler,
        Err(error) => {
            eprintln!(
                "error: cannot open the memory folder {}: {error}",
                root.display()
            );
            std::process::exit(1);
        }
    };
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_stdio(stdin.lock(), stdout.lock(), &mut |method, params| {
        handler.handle_request(method, params)
    })
}
