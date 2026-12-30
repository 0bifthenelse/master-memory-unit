//! The number that each visible change moves, and the tokens of writers at work.
use super::change_log::{self, Change};
use super::files::{atomic_write_bytes_with_metadata, FILE_MODE};
use super::locks::{RecordLock, LOCK_MAX_AGE_SECONDS};
use super::owner::{is_owner_gone, owner_line};
use super::{serialized_hash, MemoryStore, StoreError};
use crate::record::MemoryRecord;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DIRTY_DIR: &str = "internal/search/dirty";
/// A longer write may have lost its lock to another writer. Half of the lock age, as a margin.
const MAX_LOCKED_WRITE: Duration = Duration::from_secs(LOCK_MAX_AGE_SECONDS / 2);

/// True when the search index holds the same for both records.
pub(super) fn is_same_for_search(a: &MemoryRecord, b: &MemoryRecord) -> bool {
    a.path == b.path
        && a.summary == b.summary
        && a.tags == b.tags
        && a.revision == b.revision
        && a.last_write == b.last_write
        && a.content_sha256 == b.content_sha256
        && a.record_type == b.record_type
        && a.status == b.status
        && a.date == b.date
}

pub(super) fn search_visible_path(path: &Path) -> bool {
    path.components()
        .next()
        .and_then(|component| component.as_os_str().to_str())
        .is_none_or(|first| !matches!(first, "internal" | "trash" | "unit"))
}

/// File in `internal/search/dirty` that tells searches to wait while a record changes.
pub(super) struct SearchMutationToken<'a> {
    store: &'a MemoryStore,
    path: PathBuf,
    /// Generation while the token already existed.
    before: u64,
    created: SystemTime,
    is_committed: bool,
}

impl<'a> SearchMutationToken<'a> {
    pub(super) fn create(store: &'a MemoryStore, identity: &str) -> Result<Self, StoreError> {
        let dirty_dir = store.root.join(DIRTY_DIR);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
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
        let mut file = match create() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(&dirty_dir)?;
                create()?
            }
            other => other?,
        };
        let mut token = Self {
            store,
            path,
            before: 0,
            created: SystemTime::now(),
            is_committed: false,
        };
        if let Some(line) = owner_line() {
            file.write_all(line.as_bytes())?;
        }
        file.sync_all()?;
        token.before = store.search_generation()?;
        Ok(token)
    }

    /// Moves the generation, logs `changes` and removes the token. `held` proves that the caller locked
    /// every visible path in `changes`: then the order of commits is the order of writes. Without that
    /// proof, the log gets an entry only when no other writer moved the generation meanwhile.
    pub(super) fn commit(
        mut self,
        changes: &[Change],
        held: Option<&RecordLock>,
    ) -> Result<(), StoreError> {
        let guard = self.store.lock_generation()?;
        let current = self.store.search_generation()?;
        let next = self.store.write_next_generation(current)?;
        let is_lock_sound = held.is_some()
            && self
                .created
                .elapsed()
                .is_ok_and(|age| age < MAX_LOCKED_WRITE);
        if current == self.before || is_lock_sound {
            if let Err(error) = change_log::append(&self.store.search_dir(), next, changes) {
                eprintln!("[mmu] search change log not written: {error}");
            }
        }
        drop(guard);
        remove_if_present(&self.path)?;
        self.is_committed = true;
        Ok(())
    }
}

impl Drop for SearchMutationToken<'_> {
    /// The record may already be changed. An expired token makes the next search read all records.
    fn drop(&mut self) {
        if !self.is_committed {
            let _ = File::open(&self.path).and_then(|file| file.set_modified(UNIX_EPOCH));
        }
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// True for a token that is too old or whose process has ended. `None` when it is already gone.
fn is_expired_token(path: &Path) -> io::Result<Option<bool>> {
    let modified = match fs::metadata(path).and_then(|metadata| metadata.modified()) {
        Ok(modified) => modified,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let is_old = SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age.as_secs() >= LOCK_MAX_AGE_SECONDS);
    Ok(Some(
        is_old || fs::read_to_string(path).is_ok_and(|raw| is_owner_gone(&raw)),
    ))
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

    pub(crate) fn search_dir(&self) -> PathBuf {
        self.root.join("internal/search")
    }

    /// Waits up to 5 seconds for other writers.
    pub(crate) fn lock_generation(&self) -> Result<RecordLock, StoreError> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match RecordLock::acquire(self, "__SEARCH_GENERATION__") {
                Err(StoreError::Locked(_)) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => return result,
            }
        }
    }

    /// Call it with the generation lock held.
    fn write_next_generation(&self, current: u64) -> Result<u64, StoreError> {
        let next = current.saturating_add(1);
        let dir = self.search_dir();
        fs::create_dir_all(&dir)?;
        atomic_write_bytes_with_metadata(
            &dir,
            "SEARCH_GENERATION",
            format!("{next}\n").as_bytes(),
            None,
            true,
        )?;
        Ok(next)
    }

    /// Moves the generation without a log entry, so every search index is built again.
    pub fn bump_generation(&self) -> Result<u64, StoreError> {
        let _guard = self.lock_generation()?;
        self.write_next_generation(self.search_generation()?)
    }

    /// Number of writers between their record and their generation. Removes the tokens of ended writers.
    pub fn search_dirty_token_count(&self) -> Result<usize, StoreError> {
        let entries = match fs::read_dir(self.root.join(DIRTY_DIR)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(StoreError::Io(error)),
        };
        let mut active = 0;
        let mut expired = Vec::new();
        for entry in entries {
            let path = entry?.path();
            match is_expired_token(&path)? {
                Some(true) => expired.push(path),
                Some(false) => active += 1,
                None => {}
            }
        }
        if !expired.is_empty() {
            // First the generation: a stop between the two steps must not hide the change.
            self.bump_generation()?;
            for path in expired {
                remove_if_present(&path)?;
            }
        }
        Ok(active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistent::change_log::ChangeLog;
    use crate::persistent::tests::{replace_with, temp_store};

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

        let conflict = store.edit_record(rel, 99, replace_with("CHANGED"), "agent:test");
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
    fn overlapping_writers_are_logged_only_with_their_locks() {
        for is_second_locked in [true, false] {
            let (store, dir) = temp_store();
            let first_lock = RecordLock::acquire(&store, "a/ONE").unwrap();
            let second_lock = RecordLock::acquire(&store, "b/TWO").unwrap();
            let first = SearchMutationToken::create(&store, "a/ONE").unwrap();
            let second = SearchMutationToken::create(&store, "b/TWO").unwrap();
            let held = is_second_locked.then_some(&second_lock);
            first
                .commit(&[Change::Cut(Path::new("a/ONE"))], Some(&first_lock))
                .unwrap();
            second
                .commit(&[Change::Cut(Path::new("b/TWO"))], held)
                .unwrap();
            let changes = ChangeLog::read_from(&store.search_dir(), 0).changes(0, 2);
            let expected = is_second_locked.then_some(2);
            assert_eq!(changes.map(|changes| changes.len()), expected);
            fs::remove_dir_all(&dir).ok();
        }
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
        store.move_record(rel, Path::new("b/RECORD"), None).unwrap();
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
