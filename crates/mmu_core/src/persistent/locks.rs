use super::owner::{is_owner_gone, owner_line};
use crate::persistent::{MemoryStore, StoreError};
use crate::record::content_hash;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const LOCKS_NAMESPACE: &str = "internal/locks";
/// Not below `internal/locks`: programs before 0.3 delete old files there.
const RECOVERY_FILE: &str = "internal/RECOVERY";
/// After this time a lock or token counts as abandoned, even when its owner is unknown.
pub const LOCK_MAX_AGE_SECONDS: u64 = 300;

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
    /// Attempts to acquire the lock for `rel` immediately. A lock of an ended
    /// process, or one at least five minutes old, is removed and taken over.
    pub fn acquire(store: &MemoryStore, rel: &str) -> Result<Self, StoreError> {
        let locks_dir = store.root().join(LOCKS_NAMESPACE);
        let lock_path = locks_dir.join(lock_file_name(rel));

        let create = || {
            File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&lock_path)
        };
        let mut attempt = create();
        if matches!(&attempt, Err(error) if error.kind() == io::ErrorKind::NotFound) {
            fs::create_dir_all(&locks_dir)?;
            let _ = fs::set_permissions(&locks_dir, fs::Permissions::from_mode(0o700));
            attempt = create();
        }
        if matches!(&attempt, Err(error) if error.kind() == io::ErrorKind::AlreadyExists)
            && remove_abandoned(store, &lock_path, LOCK_MAX_AGE_SECONDS)?
        {
            attempt = create();
        }
        match attempt {
            Ok(mut file) => {
                // Without its line, the lock only falls under the age rule.
                if let Some(line) = owner_line() {
                    let _ = file.write_all(line.as_bytes());
                }
                Ok(RecordLock { path: lock_path })
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(StoreError::Locked(rel.to_string()))
            }
            Err(error) => Err(StoreError::Io(error)),
        }
    }
}

enum Abandoned {
    No,
    OwnerGone,
    TooOld,
}

fn abandoned_state(path: &Path, max_age_seconds: u64) -> Abandoned {
    let is_old = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age.as_secs() >= max_age_seconds);
    if is_old {
        Abandoned::TooOld
    } else if fs::read_to_string(path).is_ok_and(|raw| is_owner_gone(&raw)) {
        Abandoned::OwnerGone
    } else {
        Abandoned::No
    }
}

/// Removes the lock file when its owner is gone or it is too old. Two processes that recover the same
/// lock take turns through `internal/RECOVERY`, so neither deletes the new lock of the other.
fn remove_abandoned(store: &MemoryStore, path: &Path, max_age_seconds: u64) -> io::Result<bool> {
    if matches!(abandoned_state(path, max_age_seconds), Abandoned::No) {
        return Ok(false);
    }
    let turn = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(store.root().join(RECOVERY_FILE))?;
    let has_turn = match turn.try_lock() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => return Ok(false),
        Err(TryLockError::Error(_)) => false,
    };
    match abandoned_state(path, max_age_seconds) {
        Abandoned::TooOld => {}
        Abandoned::OwnerGone if has_turn => {}
        _ => return Ok(false),
    }
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(true),
    }
}

/// Removes lock files that are at least `max_age_seconds` old or whose process
/// has ended. Returns the number of removed locks.
pub fn recover_abandoned_locks(store: &MemoryStore, max_age_seconds: u64) -> io::Result<usize> {
    let entries = match fs::read_dir(store.root().join(LOCKS_NAMESPACE)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut removed = 0;
    for entry in entries {
        removed += usize::from(remove_abandoned(store, &entry?.path(), max_age_seconds)?);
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
}
