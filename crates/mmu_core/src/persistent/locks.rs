use crate::persistent::{MemoryStore, StoreError};
use crate::record::content_hash;
use std::fs::{self, File};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

pub const LOCKS_NAMESPACE: &str = "internal/locks";

fn lock_file_name(rel: &str) -> String {
    content_hash(rel).to_uppercase()
}

/// A narrow, cross-process exclusive lock on a single record path,
/// implemented as an atomically-created (O_EXCL) file under
/// `internal/locks`. Held for the duration of a read-modify-write sequence
/// to close the TOCTOU gap between checking a record's revision and writing
/// the new content. Released automatically on drop; a lock left behind by a
/// crashed process is a recoverable abandoned lock (see
/// `recover_abandoned_locks`).
pub struct RecordLock {
    path: PathBuf,
}

impl Drop for RecordLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl RecordLock {
    /// Attempts to acquire the lock for `rel` immediately. A lock at least
    /// five minutes old is treated as abandoned and recovered once.
    pub fn acquire(store: &MemoryStore, rel: &str) -> Result<Self, StoreError> {
        let locks_dir = store.root().join("internal").join("locks");
        let lock_path = locks_dir.join(lock_file_name(rel));

        let create = || {
            File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&lock_path)
        };
        let mut attempt = create();
        if matches!(&attempt, Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
            fs::create_dir_all(&locks_dir)?;
            let _ = fs::set_permissions(&locks_dir, fs::Permissions::from_mode(0o700));
            attempt = create();
        }
        match attempt {
            Ok(_file) => Ok(RecordLock { path: lock_path }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = fs::metadata(&lock_path)
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .and_then(|modified| std::time::SystemTime::now().duration_since(modified).ok())
                    .is_some_and(|age| age.as_secs() >= 300);
                if !stale {
                    return Err(StoreError::Locked(rel.to_string()));
                }
                fs::remove_file(&lock_path)?;
                create()
                    .map(|_file| RecordLock { path: lock_path })
                    .map_err(|error| {
                        if error.kind() == std::io::ErrorKind::AlreadyExists {
                            StoreError::Locked(rel.to_string())
                        } else {
                            StoreError::Io(error)
                        }
                    })
            }
            Err(e) => Err(StoreError::Io(e)),
        }
    }
}

/// Removes lock files older than `max_age_seconds`, recovering locks
/// abandoned by a process that crashed or was killed before releasing them.
/// Returns the number of stale locks removed.
pub fn recover_abandoned_locks(
    store: &MemoryStore,
    max_age_seconds: u64,
) -> std::io::Result<usize> {
    let locks_dir = store.root().join("internal").join("locks");
    if !locks_dir.is_dir() {
        return Ok(0);
    }

    let now = std::time::SystemTime::now();
    let mut removed = 0;
    for entry in fs::read_dir(&locks_dir)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if let Ok(modified) = metadata.modified() {
            if let Ok(age) = now.duration_since(modified) {
                if age.as_secs() >= max_age_seconds {
                    fs::remove_file(entry.path())?;
                    removed += 1;
                }
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf as StdPathBuf;

    fn temp_store() -> (MemoryStore, StdPathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_locks_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    #[test]
    fn second_acquire_on_same_path_is_rejected_while_held() {
        let (store, dir) = temp_store();
        let _guard = RecordLock::acquire(&store, "a/RECORD").unwrap();
        let result = RecordLock::acquire(&store, "a/RECORD");
        assert!(matches!(result, Err(StoreError::Locked(_))));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_is_released_on_drop_allowing_reacquire() {
        let (store, dir) = temp_store();
        {
            let _guard = RecordLock::acquire(&store, "a/RECORD").unwrap();
        }
        let result = RecordLock::acquire(&store, "a/RECORD");
        assert!(result.is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn different_paths_do_not_contend() {
        let (store, dir) = temp_store();
        let _one = RecordLock::acquire(&store, "a/ONE").unwrap();
        let two = RecordLock::acquire(&store, "a/TWO");
        assert!(two.is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recover_abandoned_locks_removes_stale_lock_files() {
        let (store, dir) = temp_store();
        let locks_dir = store.root().join("internal").join("locks");
        fs::create_dir_all(&locks_dir).unwrap();
        fs::write(locks_dir.join("STALEHASH"), b"").unwrap();

        let removed = recover_abandoned_locks(&store, 0).unwrap();
        assert_eq!(removed, 1);
        assert!(!locks_dir.join("STALEHASH").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recover_abandoned_locks_keeps_fresh_locks() {
        let (store, dir) = temp_store();
        let _guard = RecordLock::acquire(&store, "a/RECORD").unwrap();
        let removed = recover_abandoned_locks(&store, 3600).unwrap();
        assert_eq!(removed, 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_file_lives_under_internal_locks() {
        let (store, dir) = temp_store();
        let _guard = RecordLock::acquire(&store, "a/RECORD").unwrap();
        let locks_dir = store.root().join("internal").join("locks");
        let entries: Vec<_> = fs::read_dir(&locks_dir).unwrap().collect();
        assert_eq!(entries.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
    #[test]
    fn acquire_recovers_lock_at_exact_five_minute_boundary() {
        let (store, dir) = temp_store();
        let locks_dir = store.root().join("internal").join("locks");
        fs::create_dir_all(&locks_dir).unwrap();
        let path = locks_dir.join(lock_file_name("a/RECORD"));
        fs::write(&path, b"").unwrap();
        let file = File::open(&path).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(300))
            .unwrap();
        let guard = RecordLock::acquire(&store, "a/RECORD").unwrap();
        assert!(path.exists());
        drop(guard);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn acquire_rejects_lock_younger_than_five_minutes() {
        let (store, dir) = temp_store();
        let _guard = RecordLock::acquire(&store, "a/RECORD").unwrap();
        let result = RecordLock::acquire(&store, "a/RECORD");
        assert!(matches!(result, Err(StoreError::Locked(_))));
        std::fs::remove_dir_all(&dir).ok();
    }
}
