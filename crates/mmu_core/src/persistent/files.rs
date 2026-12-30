use super::{MemoryStore, StoreError};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMetadata {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

impl FileMetadata {
    pub(super) fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            mode: metadata.permissions().mode() & 0o7777,
            uid: metadata.uid(),
            gid: metadata.gid(),
        }
    }
}

pub(super) const DIR_MODE: u32 = 0o700;
pub(super) const FILE_MODE: u32 = 0o600;

/// Sets 0700 on `dir` and every ancestor up to and including `root`. Bounded
/// to the confinement root so it never touches anything outside it, and
/// idempotent so it's safe to call on already-compliant directories.
pub(super) fn enforce_dir_permissions(root: &Path, dir: &Path) {
    let mut current = dir.to_path_buf();
    loop {
        if let Ok(metadata) = fs::metadata(&current) {
            if metadata.is_dir() && metadata.permissions().mode() & 0o777 != DIR_MODE {
                let _ = fs::set_permissions(&current, fs::Permissions::from_mode(DIR_MODE));
            }
        }
        if current == root {
            break;
        }
        if !current.pop() {
            break;
        }
    }
}

/// Top-level directories that hold non-memory project content (canonical
/// source, build output, executables) rather than confined memory records.
/// Matches the skip list `tool_memory_validate` already uses, since `unit/bin` holds this
/// project's own binaries; forcing 0600 on them would strip their execute
/// bit and break the very tools that enforce this policy.
const NON_MEMORY_TOP_LEVEL_DIRS: &[&str] = &["unit"];

/// Recursively walks `dir`, setting 0700 on every directory and 0600 on
/// every regular file that doesn't already hold that mode. Symlinks are
/// skipped (never followed, never modified) so a leaked link outside the
/// tree can't be used to escalate permissions elsewhere. `is_top_level`
/// gates the `NON_MEMORY_TOP_LEVEL_DIRS` skip so a namespace legitimately
/// named e.g. "unit" deeper in the tree is still hardened normally. Returns
/// the number of directories and files actually changed.
fn harden_dir_recursive(
    dir: &Path,
    is_top_level: bool,
    dirs_fixed: &mut u64,
    files_fixed: &mut u64,
) -> io::Result<()> {
    let metadata = fs::symlink_metadata(dir)?;
    if metadata.is_symlink() {
        return Ok(());
    }
    if metadata.permissions().mode() & 0o777 != DIR_MODE {
        fs::set_permissions(dir, fs::Permissions::from_mode(DIR_MODE))?;
        *dirs_fixed += 1;
    }

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if is_top_level {
            if let Some(name) = entry.file_name().to_str() {
                if NON_MEMORY_TOP_LEVEL_DIRS.contains(&name) {
                    continue;
                }
            }
        }
        if file_type.is_dir() {
            harden_dir_recursive(&path, false, dirs_fixed, files_fixed)?;
        } else if file_type.is_file() {
            let file_mode = fs::metadata(&path)?.permissions().mode() & 0o777;
            if file_mode != FILE_MODE {
                fs::set_permissions(&path, fs::Permissions::from_mode(FILE_MODE))?;
                *files_fixed += 1;
            }
        }
    }
    Ok(())
}

fn metadata_mismatch(path: &Path, expected: FileMetadata, actual: FileMetadata) -> StoreError {
    StoreError::MetadataMismatch {
        path: path.display().to_string(),
        expected_mode: expected.mode,
        expected_uid: expected.uid,
        expected_gid: expected.gid,
        actual_mode: actual.mode,
        actual_uid: actual.uid,
        actual_gid: actual.gid,
    }
}

/// Writes bytes atomically while preserving and verifying an existing target's
/// mode/owner. When `fsync` is true, the transaction file is flushed and
/// fsynced before the pre-rename identity check and the containing
/// directory is fsynced after rename, guaranteeing durability against a
/// crash. When `fsync` is false, the write is still atomic (rename-based,
/// never a torn file) but not guaranteed durable: acceptable only for
/// best-effort metadata such as read-touch bookkeeping that callers must be
/// able to lose without correctness impact.
pub(super) fn atomic_write_bytes_with_metadata(
    dir: &Path,
    filename: &str,
    contents: &[u8],
    expected: Option<FileMetadata>,
    fsync: bool,
) -> Result<(), StoreError> {
    let target = dir.join(filename);
    let expected = expected.or_else(|| {
        fs::symlink_metadata(&target)
            .ok()
            .map(|metadata| FileMetadata::from_metadata(&metadata))
    });
    let txn_name = format!("TXN_{filename}_{}", std::process::id());
    let txn_path = dir.join(&txn_name);

    {
        let mut file = File::create(&txn_path)?;
        let mode = expected.map(|metadata| metadata.mode).unwrap_or(FILE_MODE);
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(contents)?;
        if fsync {
            file.sync_all()?;
        }
    }

    if let Some(expected) = expected {
        let actual = FileMetadata::from_metadata(&fs::symlink_metadata(&txn_path)?);
        if actual.uid != expected.uid || actual.gid != expected.gid || actual.mode != expected.mode
        {
            let _ = fs::remove_file(&txn_path);
            return Err(metadata_mismatch(&txn_path, expected, actual));
        }
    }

    fs::rename(&txn_path, &target)?;

    if fsync {
        if let Ok(dir_handle) = File::open(dir) {
            dir_handle.sync_all()?;
        }
    }

    if let Some(expected) = expected {
        let actual = FileMetadata::from_metadata(&fs::symlink_metadata(&target)?);
        if actual != expected {
            return Err(metadata_mismatch(&target, expected, actual));
        }
    }

    Ok(())
}

/// Writes `contents` into `dir/filename` atomically using the standard
/// 0600/owner inherited from the creating process. Always durable (fsynced).
pub fn atomic_write_bytes(dir: &Path, filename: &str, contents: &[u8]) -> io::Result<()> {
    atomic_write_bytes_with_metadata(dir, filename, contents, None, true).map_err(into_io_error)
}

/// Like `atomic_write_bytes` without fsync: only for files that can be built again from the records.
pub fn atomic_write_derived(dir: &Path, filename: &str, contents: &[u8]) -> io::Result<()> {
    atomic_write_bytes_with_metadata(dir, filename, contents, None, false).map_err(into_io_error)
}

fn into_io_error(error: StoreError) -> io::Error {
    match error {
        StoreError::Io(error) => error,
        other => io::Error::other(other),
    }
}

impl MemoryStore {
    /// Retroactively enforces 0700/0600 across the entire store, covering
    /// directories and files that predate the forward-only enforcement
    /// applied by `open`/`resolve_dir`/`confined_record_path`/writes (e.g.
    /// content that existed before this project's permission hardening was
    /// added, or was created by an external tool). Skips the top-level
    /// `unit/` tree (canonical source, build output, binaries) so it never
    /// strips the execute bit from this project's own executables. Returns
    /// `(dirs_fixed, files_fixed)`.
    pub fn harden_all_permissions(&self) -> Result<(u64, u64), StoreError> {
        let mut dirs_fixed = 0u64;
        let mut files_fixed = 0u64;
        harden_dir_recursive(&self.root, true, &mut dirs_fixed, &mut files_fixed)?;
        Ok((dirs_fixed, files_fixed))
    }
}
