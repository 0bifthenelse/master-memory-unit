use super::files::{atomic_write_bytes_with_metadata, FILE_MODE};
use super::locks::RecordLock;
use super::{serialized_hash, MemoryStore, StoreError};
use crate::record::MemoryRecord;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SearchProjection {
    path: String,
    summary: String,
    tags: Vec<String>,
    revision: u32,
    last_write: String,
    content_bytes: u64,
    token_estimate: u64,
    content_sha256: String,
    record_type: String,
    status: Option<String>,
    date: Option<String>,
    content: String,
}

impl From<&MemoryRecord> for SearchProjection {
    fn from(record: &MemoryRecord) -> Self {
        Self {
            path: record.path.clone(),
            summary: record.summary.clone(),
            tags: record.tags.clone(),
            revision: record.revision,
            last_write: record.last_write.clone(),
            content_bytes: record.content_bytes,
            token_estimate: record.token_estimate,
            content_sha256: record.content_sha256.clone(),
            record_type: record.record_type.clone(),
            status: record.status.clone(),
            date: record.date.clone(),
            content: record.content.clone(),
        }
    }
}

pub(super) fn search_visible_path(path: &Path) -> bool {
    path.components()
        .next()
        .and_then(|component| component.as_os_str().to_str())
        .is_none_or(|first| !matches!(first, "internal" | "trash" | "unit"))
}

pub(super) struct SearchMutationToken<'a> {
    store: &'a MemoryStore,
    path: PathBuf,
    committed: bool,
}

impl<'a> SearchMutationToken<'a> {
    pub(super) fn create(store: &'a MemoryStore, identity: &str) -> Result<Self, StoreError> {
        let dirty_dir = store.root.join("internal/search/dirty");
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!(
            "{}_{nonce}_{}",
            std::process::id(),
            serialized_hash(identity)[..16].to_ascii_uppercase()
        );
        let path = dirty_dir.join(name);
        let create = || {
            File::options()
                .create_new(true)
                .write(true)
                .mode(FILE_MODE)
                .open(&path)
        };
        let file = match create() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(&dirty_dir)?;
                create()?
            }
            other => other?,
        };
        file.sync_all()?;
        Ok(Self {
            store,
            path,
            committed: false,
        })
    }

    pub(super) fn commit(mut self) -> Result<u64, StoreError> {
        let generation = self.store.increment_search_generation()?;
        fs::remove_file(&self.path)?;
        self.committed = true;
        Ok(generation)
    }
}

impl Drop for SearchMutationToken<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl MemoryStore {
    pub fn search_generation(&self) -> Result<u64, StoreError> {
        let path = self.root.join("internal/search/SEARCH_GENERATION");
        match fs::read_to_string(path) {
            Ok(raw) => raw.trim().parse().map_err(|_| {
                StoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "malformed search generation",
                ))
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(StoreError::Io(error)),
        }
    }

    fn increment_search_generation(&self) -> Result<u64, StoreError> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let guard = loop {
            match RecordLock::acquire(self, "__SEARCH_GENERATION__") {
                Ok(guard) => break guard,
                Err(StoreError::Locked(_)) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        };
        let next = self.search_generation()?.saturating_add(1);
        let dir = self.root.join("internal/search");
        fs::create_dir_all(&dir)?;
        atomic_write_bytes_with_metadata(
            &dir,
            "SEARCH_GENERATION",
            format!("{next}\n").as_bytes(),
            None,
            true,
        )?;
        drop(guard);
        Ok(next)
    }

    pub fn search_dirty_token_count(&self) -> Result<usize, StoreError> {
        let dir = self.root.join("internal/search/dirty");
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(StoreError::Io(error)),
        };
        let now = std::time::SystemTime::now();
        let mut active = 0;
        let mut recovered = false;
        for entry in entries {
            let entry = entry?;
            let stale = entry
                .metadata()?
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age.as_secs() >= 300);
            if stale {
                fs::remove_file(entry.path())?;
                recovered = true;
            } else {
                active += 1;
            }
        }
        if recovered {
            self.increment_search_generation()?;
        }
        Ok(active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistent::tests::temp_store;

    #[test]
    fn search_generation_tracks_only_visible_projection_changes() {
        let (store, dir) = temp_store();
        let rel = Path::new("a/RECORD");
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:test".to_string(),
            "SUMMARY".to_string(),
            vec!["tag".to_string()],
            "CONTENT".to_string(),
        );
        assert_eq!(store.search_generation().unwrap(), 0);
        store.write_record_atomic(rel, &record).unwrap();
        assert_eq!(store.search_generation().unwrap(), 1);
        assert_eq!(store.search_dirty_token_count().unwrap(), 0);

        let mut touched = store.read_record(rel).unwrap();
        touched.touch_read("agent:test");
        store.write_record_atomic(rel, &touched).unwrap();
        assert_eq!(store.search_generation().unwrap(), 1);

        let conflict =
            store.write_with_expected_revision(rel, 99, "CHANGED".to_string(), "agent:test");
        assert!(matches!(conflict, Err(StoreError::RevisionConflict { .. })));
        assert_eq!(store.search_generation().unwrap(), 1);
        assert_eq!(store.search_dirty_token_count().unwrap(), 0);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn concurrent_different_path_writes_advance_generation_without_leaks() {
        let (store, dir) = temp_store();
        let root = store.root().to_path_buf();
        let threads = ["a/ONE", "b/TWO"].map(|path| {
            let root = root.clone();
            std::thread::spawn(move || {
                let store = MemoryStore::open(root).unwrap();
                let record = MemoryRecord::new(
                    path.to_string(),
                    "agent:test".to_string(),
                    "SUMMARY".to_string(),
                    vec![],
                    "CONTENT".to_string(),
                );
                store.write_record_atomic(Path::new(path), &record).unwrap();
            })
        });
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(store.search_generation().unwrap(), 2);
        assert_eq!(store.search_dirty_token_count().unwrap(), 0);
        fs::remove_dir_all(&dir).ok();
    }
    #[test]
    fn move_trash_restore_and_purge_each_advance_search_generation() {
        let (store, dir) = temp_store();
        let rel = Path::new("a/RECORD");
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:test".to_string(),
            "SUMMARY".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        store.write_record_atomic(rel, &record).unwrap();
        assert_eq!(store.search_generation().unwrap(), 1);
        store.move_record(rel, Path::new("b/RECORD")).unwrap();
        assert_eq!(store.search_generation().unwrap(), 2);
        store.trash_record(Path::new("b/RECORD")).unwrap();
        assert_eq!(store.search_generation().unwrap(), 3);
        store.restore_record(Path::new("b/RECORD")).unwrap();
        assert_eq!(store.search_generation().unwrap(), 4);
        let trashed = store.trash_record(Path::new("b/RECORD")).unwrap();
        store.purge_record(&trashed).unwrap();
        assert_eq!(store.search_generation().unwrap(), 6);
        assert_eq!(store.search_dirty_token_count().unwrap(), 0);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn abandoned_dirty_token_is_recovered_and_advances_generation() {
        let (store, dir) = temp_store();
        let dirty = dir.join("internal/search/dirty");
        fs::create_dir_all(&dirty).unwrap();
        let token = dirty.join("ABANDONED");
        fs::write(&token, b"").unwrap();
        let file = File::open(&token).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(301))
            .unwrap();

        assert_eq!(store.search_dirty_token_count().unwrap(), 0);
        assert!(!token.exists());
        assert_eq!(store.search_generation().unwrap(), 1);
        fs::remove_dir_all(&dir).ok();
    }
}
