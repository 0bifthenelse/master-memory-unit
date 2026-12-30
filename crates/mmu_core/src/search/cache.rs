//! The search index of one process, kept equal to the store without a walk for each change.
use super::snapshot::{load_snapshot, save_snapshot};
use super::{PathMeta, SearchIndex};
use crate::path_policy::PathPolicy;
use crate::persistent::change_log::{self, ChangeLog, LoggedChange};
use crate::persistent::{MemoryStore, StoreError};
use std::time::{Duration, Instant};

const BUSY: &str = "SEARCH_INDEX_BUSY";
/// A longer log is replaced by a new saved index. 256 KB are about 150 changes, read in 2 ms.
const MAX_LOG_BYTES: u64 = 256 * 1024;

struct CachedIndex {
    generation: u64,
    index: SearchIndex,
    /// Position in the change log after the applied entries. 0 when unknown.
    log_end: u64,
}

/// Search index of this process. Key: store generation. Limit: one index. Changes of all writers come from the change log.
#[derive(Default)]
pub struct SearchCache {
    cached: Option<CachedIndex>,
}

fn generation_of(store: &MemoryStore) -> Result<u64, String> {
    store.search_generation().map_err(|error| error.to_string())
}

/// Waits up to 5 seconds until no writer is between its record and its generation.
fn wait_for_clean_search(store: &MemoryStore) -> Result<(), String> {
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
            let log_end = self.cached.as_ref().map_or(0, |cached| cached.log_end);
            // Before the saved index: a writer of that index empties the log after it.
            let mut log = ChangeLog::read_from(&store.search_dir(), log_end);
            if self.catch_up(store, &log, generation) {
                return Ok("memory");
            }
            if log_end > 0 {
                log = ChangeLog::read_from(&store.search_dir(), 0);
                if self.catch_up(store, &log, generation) {
                    return Ok("memory");
                }
            }
            // Released before the next index is loaded, so two never exist at once.
            self.cached = None;
            self.cached =
                load_snapshot(&store.search_dir(), generation).map(|(generation, index)| {
                    CachedIndex {
                        generation,
                        index,
                        log_end: 0,
                    }
                });
            if self.catch_up(store, &log, generation) {
                return Ok("persisted");
            }
            if self.rebuild(store, policy, generation)? {
                return Ok("rebuilt");
            }
        }
        Err(BUSY.to_string())
    }

    /// Applies the logged changes up to `generation`. False when a step is missing: nothing is changed then.
    fn catch_up(&mut self, store: &MemoryStore, log: &ChangeLog, generation: u64) -> bool {
        let Some(cached) = self.cached.as_mut() else {
            return false;
        };
        let Some(changes) = log.changes(cached.generation, generation) else {
            return false;
        };
        for change in changes {
            match change {
                LoggedChange::Put(record) => {
                    cached
                        .index
                        .insert(PathMeta::from_record(&record.path, &record));
                }
                LoggedChange::Cut(path) => cached.index.remove_path(&path),
            }
        }
        cached.generation = generation;
        cached.log_end = if log.len() > MAX_LOG_BYTES {
            save_base(store, cached);
            0
        } else {
            log.end(generation)
        };
        true
    }

    /// Moves the generation, so that no process goes on with an older index, and reads every record.
    /// Returns the new generation, or `SEARCH_INDEX_BUSY` when writers never paused.
    pub fn reindex(&mut self, store: &MemoryStore, policy: &PathPolicy) -> Result<u64, String> {
        wait_for_clean_search(store)?;
        store.bump_generation().map_err(|error| error.to_string())?;
        for _attempt in 0..3 {
            let generation = generation_of(store)?;
            if self.rebuild(store, policy, generation)? {
                return Ok(generation);
            }
        }
        Err(BUSY.to_string())
    }

    /// Reads every record and saves the index for `generation`. False when a writer moved the store meanwhile.
    fn rebuild(
        &mut self,
        store: &MemoryStore,
        policy: &PathPolicy,
        generation: u64,
    ) -> Result<bool, String> {
        self.cached = None;
        let index = SearchIndex::build_from_store_with_policy(store, policy)
            .map_err(|error| error.to_string())?;
        wait_for_clean_search(store)?;
        if generation_of(store)? != generation {
            return Ok(false);
        }
        let cached = self.cached.insert(CachedIndex {
            generation,
            index,
            log_end: 0,
        });
        save_base(store, cached);
        Ok(true)
    }
}

/// Saves the index and empties the change log, unless a writer moved the store meanwhile.
/// A failure costs the next process time, never a result.
fn save_base(store: &MemoryStore, cached: &CachedIndex) {
    let save = || -> Result<(), StoreError> {
        let _guard = store.lock_generation()?;
        if store.search_generation()? == cached.generation {
            let dir = store.search_dir();
            std::fs::create_dir_all(&dir)?;
            save_snapshot(&dir, cached.generation, &cached.index)?;
            change_log::clear(&dir)?;
        }
        Ok(())
    };
    if let Err(error) = save() {
        eprintln!("[mmu] search index not saved: {error}");
    }
}
