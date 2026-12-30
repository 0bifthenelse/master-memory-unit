//! Search index state for this process and the search and context-pack tools.
use crate::arguments::arg_str;
use mmu_core::{build_context_pack, MemoryRecord, SearchIndex, SearchSnapshot};
use serde_json::{json, Value};
#[cfg(test)]
use std::collections::BTreeMap;
use std::fs;
#[cfg(test)]
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

#[cfg(test)]
static CANONICAL_SEARCH_TREE_WALKS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
pub(crate) fn register_search_tree_walk_root(root: &Path) {
    CANONICAL_SEARCH_TREE_WALKS
        .lock()
        .unwrap()
        .insert(root.to_path_buf(), 0);
}
#[cfg(test)]
pub(crate) fn unregister_search_tree_walk_root(root: &Path) {
    CANONICAL_SEARCH_TREE_WALKS.lock().unwrap().remove(root);
}
#[cfg(test)]
pub(crate) fn search_tree_walk_count(root: &Path) -> usize {
    CANONICAL_SEARCH_TREE_WALKS
        .lock()
        .unwrap()
        .get(root)
        .copied()
        .unwrap_or(0)
}
#[derive(Default)]
pub(crate) struct SearchState {
    index: Option<Arc<SearchIndex>>,
    generation: u64,
    source: Option<&'static str>,
}

/// Search-visible paths: first component is not internal, trash or unit.
pub(crate) fn search_visible(path: &str) -> bool {
    !matches!(
        path.split('/').next().unwrap_or_default(),
        "internal" | "trash" | "unit"
    )
}

impl crate::McpHandler {
    pub(crate) fn wait_for_clean_search(&self) -> Result<(), String> {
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

    pub(crate) fn publish_search_state(
        &self,
        index: Arc<SearchIndex>,
        generation: u64,
        source: &'static str,
    ) {
        let mut state = self.search_state.lock().expect("search state poisoned");
        state.index = Some(index);
        state.generation = generation;
        state.source = Some(source);
    }

    pub(crate) fn fresh_search_state(
        &self,
    ) -> Result<(Arc<SearchIndex>, &'static str, u64), String> {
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
    pub(crate) fn apply_search_delta(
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

    pub(crate) fn search_generation_now(&self) -> u64 {
        self.store.search_generation().unwrap_or(u64::MAX)
    }

    pub(crate) fn tool_memory_search(&self, args: &Value) -> Result<Value, String> {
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

    pub(crate) fn tool_memory_context_pack(&self, args: &Value) -> Result<Value, String> {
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
}
