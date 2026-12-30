//! The search index of one process, kept equal to the store without a walk for each change.
use super::snapshot::{load_snapshot, save_snapshot};
use super::{PathMeta, SearchIndex};
use crate::path_policy::PathPolicy;
use crate::persistent::MemoryStore;
use crate::record::MemoryRecord;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BUSY: &str = "SEARCH_INDEX_BUSY";

struct CachedIndex {
    generation: u64,
    index: SearchIndex,
}

/// Search index of this process. Key: store generation. Limit: one index. Cleared when another writer moved the store.
#[derive(Default)]
pub struct SearchCache {
    cached: Option<CachedIndex>,
}

fn search_dir(store: &MemoryStore) -> PathBuf {
    store.root().join("internal/search")
}

fn generation_of(store: &MemoryStore) -> Result<u64, String> {
    store.search_generation().map_err(|error| error.to_string())
}

/// Search-visible paths: the first component is not internal, trash or unit.
pub fn search_visible(path: &str) -> bool {
    !matches!(
        path.split('/').next().unwrap_or_default(),
        "internal" | "trash" | "unit"
    )
}

/// Waits up to 5 seconds until no writer is between its record and its generation.
pub fn wait_for_clean_search(store: &MemoryStore) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while store
        .search_dirty_token_count()
        .map_err(|error| error.to_string())?
        != 0
    {
        if Instant::now() >= deadline {
            return Err(BUSY.to_string());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

impl SearchCache {
    /// The index for the current generation, where it came from (`memory`, `persisted`, `rebuilt`), and the generation.
    pub fn fresh(
        &mut self,
        store: &MemoryStore,
        policy: &PathPolicy,
    ) -> Result<(&SearchIndex, &'static str, u64), String> {
        let source = self.refresh(store, policy)?;
        let cached = self.cached.as_ref().ok_or(BUSY)?;
        Ok((&cached.index, source, cached.generation))
    }

    fn refresh(
        &mut self,
        store: &MemoryStore,
        policy: &PathPolicy,
    ) -> Result<&'static str, String> {
        for _attempt in 0..3 {
            wait_for_clean_search(store)?;
            let generation = generation_of(store)?;
            if self
                .cached
                .as_ref()
                .is_some_and(|cached| cached.generation == generation)
            {
                return Ok("memory");
            }
            // Released before the next index is loaded, so two never exist at once.
            self.cached = None;
            if let Some(index) = load_snapshot(&search_dir(store), generation) {
                self.cached = Some(CachedIndex { generation, index });
                return Ok("persisted");
            }
            if self.rebuild(store, policy, generation)?.is_some() {
                return Ok("rebuilt");
            }
        }
        Err(BUSY.to_string())
    }

    /// Reads every record and saves the snapshot for `generation`. `None` when a writer moved the store meanwhile.
    pub fn rebuild(
        &mut self,
        store: &MemoryStore,
        policy: &PathPolicy,
        generation: u64,
    ) -> Result<Option<&SearchIndex>, String> {
        self.cached = None;
        let index = SearchIndex::build_from_store_with_policy(store, policy)
            .map_err(|error| error.to_string())?;
        wait_for_clean_search(store)?;
        if generation_of(store)? != generation {
            return Ok(None);
        }
        let dir = search_dir(store);
        std::fs::create_dir_all(&dir)
            .and_then(|()| save_snapshot(&dir, generation, &index))
            .map_err(|error| error.to_string())?;
        let cached = self.cached.insert(CachedIndex { generation, index });
        Ok(Some(&cached.index))
    }

    /// Applies one known mutation and saves the snapshot, so no later reader has to walk the store.
    /// `expected_bumps`: how often this mutation moved the generation. Any other distance means that
    /// a different writer came between, and the next search loads or rebuilds the index.
    pub fn apply_changes(
        &mut self,
        store: &MemoryStore,
        generation_before: u64,
        expected_bumps: u64,
        changes: Vec<(String, Option<MemoryRecord>)>,
    ) {
        let cached = self.cached.take();
        let Ok(generation) = store.search_generation() else {
            return;
        };
        if generation_before.checked_add(expected_bumps) != Some(generation) {
            return;
        }
        if expected_bumps == 0 {
            self.cached = cached;
            return;
        }
        let dir = search_dir(store);
        let Some(mut index) = cached
            .filter(|cached| cached.generation == generation_before)
            .map(|cached| cached.index)
            .or_else(|| load_snapshot(&dir, generation_before))
        else {
            return;
        };
        for (path, record) in changes {
            match record {
                Some(record) if search_visible(&path) => {
                    index.insert(PathMeta::from_record(&path, &record));
                }
                _ => index.remove_path(&path),
            }
        }
        if let Err(error) = save_snapshot(&dir, generation, &index) {
            eprintln!("[master-memory-unit] search snapshot save failed: {error}");
        }
        self.cached = Some(CachedIndex { generation, index });
    }
}
