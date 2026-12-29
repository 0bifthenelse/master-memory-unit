pub mod journal;
pub mod locks;

use self::journal::{append_journal_entry, JournalEntry};
use self::locks::RecordLock;
use crate::paths::{canonicalize_memory_path, confine_to_root, validate_relative_path, PathError};
use crate::record::{
    estimate_tokens, normalize_tags, validate_task_fields, MemoryRecord, RecordError,
    MAX_RECORD_TOKENS,
};
use crate::validation::{validate_record_fields, ValidationError};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMetadata {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

impl FileMetadata {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            mode: metadata.permissions().mode() & 0o7777,
            uid: metadata.uid(),
            gid: metadata.gid(),
        }
    }
}

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Sets 0700 on `dir` and every ancestor up to and including `root`. Bounded
/// to the confinement root so it never touches anything outside it, and
/// idempotent so it's safe to call on already-compliant directories.
fn enforce_dir_permissions(root: &Path, dir: &Path) {
    let mut current = dir.to_path_buf();
    loop {
        if let Ok(metadata) = fs::metadata(&current) {
            if metadata.is_dir() {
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
/// Matches the skip list `SearchIndex::build_from_store` and
/// `tool_memory_validate` already use, since `unit/bin` holds this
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

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("invalid path: {0}")]
    Path(#[from] PathError),
    #[error("record error: {0}")]
    Record(#[from] RecordError),
    #[error(transparent)]
    Validation(#[from] Box<ValidationError>),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("record not found: {0}")]
    NotFound(String),
    #[error("revision conflict: expected {expected}, found {actual}")]
    RevisionConflict { expected: u32, actual: u32 },
    #[error("record already exists at destination: {0}")]
    AlreadyExists(String),
    #[error("purge is only permitted on records already inside trash/: {0}")]
    PurgeRequiresTrash(String),
    #[error("record is locked by another writer: {0}")]
    Locked(String),
    #[error(
        "file metadata mismatch at {path}: expected mode={expected_mode:o} uid={expected_uid} gid={expected_gid}, found mode={actual_mode:o} uid={actual_uid} gid={actual_gid}"
    )]
    MetadataMismatch {
        path: String,
        expected_mode: u32,
        expected_uid: u32,
        expected_gid: u32,
        actual_mode: u32,
        actual_uid: u32,
        actual_gid: u32,
    },
    #[error("snapshot hash mismatch at {path}: expected {expected}, found {actual}")]
    SnapshotHashMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("snapshot canonical path mismatch at {path}: record declares {declared}")]
    SnapshotPathMismatch { path: String, declared: String },
    #[error(
        "RECORD_TOO_LARGE: content is {tokens} tokens, max 500. Rewrite the whole record as a summary of at most 500 tokens and save it with memory_update."
    )]
    RecordTooLarge { tokens: u64 },
    #[error("{0}")]
    InvalidTask(String),
}

/// Minimum age of LAST_READ before a read rewrites the read receipt.
const READ_TOUCH_INTERVAL_SECONDS: i64 = 3600;

/// Task conversion/update request: (type, status, date). An empty type keeps
/// the record's current type.
pub type TaskUpdate = (String, Option<String>, Option<String>);

fn is_trash_path(rel: &Path) -> bool {
    rel.components()
        .any(|component| component.as_os_str() == TRASH_NAMESPACE)
}

/// Rejects non-trash content above the per-record token cap.
pub fn check_record_size(rel: &Path, content: &str) -> Result<(), StoreError> {
    let tokens = estimate_tokens(content);
    if !is_trash_path(rel) && tokens > MAX_RECORD_TOKENS {
        return Err(StoreError::RecordTooLarge { tokens });
    }
    Ok(())
}

fn apply_task_update(record: &mut MemoryRecord, task: TaskUpdate) -> Result<(), StoreError> {
    let (kind, status, date) = task;
    let kind = kind.trim().to_ascii_uppercase();
    let explicit = !kind.is_empty();
    let target = if explicit {
        kind
    } else {
        record.record_type.clone()
    };
    match target.as_str() {
        "TASK" => {
            let status = status.or_else(|| record.status.clone());
            let date = date.or_else(|| record.date.clone());
            let (Some(status), Some(date)) = (status, date) else {
                return Err(StoreError::InvalidTask(
                    "INVALID_TASK: status must be open|done|cancelled and date YYYY-MM-DD"
                        .to_string(),
                ));
            };
            let (status, date) =
                validate_task_fields(&status, &date).map_err(StoreError::InvalidTask)?;
            record.record_type = "TASK".to_string();
            record.status = Some(status);
            record.date = Some(date);
        }
        "MEMORY" => {
            if status.is_some() || date.is_some() {
                return Err(StoreError::InvalidTask(if explicit {
                    "INVALID_TASK: status/date only apply to type task".to_string()
                } else {
                    "NOT_A_TASK: status/date need type task".to_string()
                }));
            }
            record.record_type = "MEMORY".to_string();
            record.status = None;
            record.date = None;
        }
        other => {
            return Err(StoreError::InvalidTask(format!(
                "INVALID_TASK: unknown type '{other}', expected memory|task"
            )))
        }
    }
    Ok(())
}

pub const TRASH_NAMESPACE: &str = "trash";

fn serialized_hash(serialized: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchProjection {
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

fn search_visible_path(path: &Path) -> bool {
    path.components()
        .next()
        .and_then(|component| component.as_os_str().to_str())
        .is_none_or(|first| !matches!(first, "internal" | "trash" | "unit"))
}

struct SearchMutationToken<'a> {
    store: &'a MemoryStore,
    path: PathBuf,
    committed: bool,
}

impl<'a> SearchMutationToken<'a> {
    fn create(store: &'a MemoryStore, identity: &str) -> Result<Self, StoreError> {
        let dirty_dir = store.root.join("internal/search/dirty");
        fs::create_dir_all(&dirty_dir)?;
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
        let file = File::options().create_new(true).write(true).open(&path)?;
        file.set_permissions(fs::Permissions::from_mode(FILE_MODE))?;
        file.sync_all()?;
        Ok(Self {
            store,
            path,
            committed: false,
        })
    }

    fn commit(mut self) -> Result<u64, StoreError> {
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

/// Writes bytes atomically while preserving and verifying an existing target's
/// mode/owner. When `fsync` is true, the transaction file is flushed and
/// fsynced before the pre-rename identity check and the containing
/// directory is fsynced after rename, guaranteeing durability against a
/// crash. When `fsync` is false, the write is still atomic (rename-based,
/// never a torn file) but not guaranteed durable: acceptable only for
/// best-effort metadata such as read-touch bookkeeping that callers must be
/// able to lose without correctness impact.
fn atomic_write_bytes_with_metadata(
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
    atomic_write_bytes_with_metadata(dir, filename, contents, None, true).map_err(|error| {
        match error {
            StoreError::Io(error) => error,
            other => io::Error::other(other),
        }
    })
}

pub struct MemoryStore {
    root: PathBuf,
}

impl MemoryStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let _ = fs::set_permissions(&root, fs::Permissions::from_mode(DIR_MODE));
        Ok(MemoryStore { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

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

    fn confined_record_path(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        validate_relative_path(rel, true)?;
        let candidate = self.root.join(rel);
        if let Some(parent) = candidate.parent() {
            fs::create_dir_all(parent)?;
            enforce_dir_permissions(&self.root, parent);
        }
        Ok(confine_to_root(&self.root, &candidate)?)
    }

    /// Validates and confines a record path for reading without creating
    /// directories or changing permissions.
    fn record_path_for_read(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        validate_relative_path(rel, true)?;
        Ok(confine_to_root(&self.root, &self.root.join(rel))?)
    }

    fn confined_legacy_record_path(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        canonicalize_memory_path(rel, true)?;
        let candidate = self.root.join(rel);
        if let Some(parent) = candidate.parent() {
            fs::create_dir_all(parent)?;
            enforce_dir_permissions(&self.root, parent);
        }
        Ok(confine_to_root(&self.root, &candidate)?)
    }

    /// Confines a directory-namespace path (may be empty for the store root).
    pub fn resolve_dir(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        if rel.as_os_str().is_empty() {
            return Ok(self.root.clone());
        }
        validate_relative_path(rel, false)?;
        let candidate = self.root.join(rel);
        fs::create_dir_all(&candidate)?;
        enforce_dir_permissions(&self.root, &candidate);
        Ok(confine_to_root(&self.root, &candidate)?)
    }

    pub fn read_record(&self, rel: &Path) -> Result<MemoryRecord, StoreError> {
        let full = self.record_path_for_read(rel)?;
        if !full.is_file() {
            return Err(StoreError::NotFound(rel.display().to_string()));
        }
        let raw = fs::read_to_string(&full)?;
        Ok(MemoryRecord::parse(&raw)?)
    }

    /// Reads a record and durably updates only its read receipt.
    ///
    /// The record is parsed exactly once while holding its per-record lock,
    /// then rewritten through the same metadata-checked atomic replacement
    /// used by normal writes. The read receipt does not alter the search
    /// projection, so this path deliberately never creates a search mutation
    /// token or advances the search generation. It is also intentionally not
    /// fsynced: last_read/last_read_by is best-effort telemetry, and forcing
    /// durable disk sync on every read call would make plain reads pay the
    /// same physical write cost as content mutations. Losing the very last
    /// touch update to a crash is acceptable; the record content and
    /// revision, both written durably elsewhere, are unaffected.
    pub fn read_record_with_touch(
        &self,
        rel: &Path,
        agent: &str,
        expected_revision: Option<u32>,
    ) -> Result<MemoryRecord, StoreError> {
        let relative = rel.to_string_lossy().to_string();
        let _guard = RecordLock::acquire(self, &relative)?;
        let full = self.record_path_for_read(rel)?;
        if !full.is_file() {
            return Err(StoreError::NotFound(relative));
        }

        let raw = fs::read_to_string(&full)?;
        let mut record = MemoryRecord::parse(&raw)?;
        if let Some(expected) = expected_revision {
            if record.revision != expected {
                return Err(StoreError::RevisionConflict {
                    expected,
                    actual: record.revision,
                });
            }
        }
        if record.path != relative {
            return Err(StoreError::SnapshotPathMismatch {
                path: relative,
                declared: record.path,
            });
        }
        validate_record_fields(&record.path, &record.summary, &record.content).map_err(Box::new)?;
        let recently_read = record
            .last_read
            .as_deref()
            .and_then(|raw| {
                time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339)
                    .ok()
            })
            .is_some_and(|at| {
                (time::OffsetDateTime::now_utc() - at).whole_seconds() < READ_TOUCH_INTERVAL_SECONDS
            });
        if recently_read {
            return Ok(record);
        }
        let metadata = FileMetadata::from_metadata(&fs::symlink_metadata(&full)?);
        record.touch_read(agent);

        let dir = full.parent().ok_or_else(|| {
            StoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))
        })?;
        let filename = full
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid record filename")
            })?;
        atomic_write_bytes_with_metadata(
            dir,
            filename,
            record.serialize().as_bytes(),
            Some(metadata),
            false,
        )?;
        Ok(record)
    }

    /// Persists `record` atomically through the canonical path and validation
    /// boundary. The serialized envelope is never allowed to claim a
    /// different location than the relative path argument.
    pub fn write_record_atomic(&self, rel: &Path, record: &MemoryRecord) -> Result<(), StoreError> {
        let relative = rel.to_string_lossy();
        if record.path != relative {
            return Err(StoreError::SnapshotPathMismatch {
                path: relative.to_string(),
                declared: record.path.clone(),
            });
        }
        validate_record_fields(&record.path, &record.summary, &record.content).map_err(Box::new)?;
        check_record_size(rel, &record.content)?;
        let full = self.confined_record_path(rel)?;
        let previous_projection = fs::read_to_string(&full)
            .ok()
            .and_then(|raw| MemoryRecord::parse(&raw).ok())
            .map(|previous| SearchProjection::from(&previous));
        let next_projection = SearchProjection::from(record);
        let mutation = (search_visible_path(rel)
            && previous_projection.as_ref() != Some(&next_projection))
        .then(|| SearchMutationToken::create(self, &relative))
        .transpose()?;
        let dir = full.parent().ok_or_else(|| {
            StoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))
        })?;
        let filename = full
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("RECORD");
        let expected_metadata = fs::symlink_metadata(&full)
            .ok()
            .map(|metadata| FileMetadata::from_metadata(&metadata));
        atomic_write_bytes_with_metadata(
            dir,
            filename,
            record.serialize().as_bytes(),
            expected_metadata,
            true,
        )?;
        if let Some(mutation) = mutation {
            mutation.commit()?;
        }
        Ok(())
    }

    /// Captures the parsed record and its exact serialized payload. The raw
    /// payload is retained for normalization rollback/recovery, where
    /// reserialization could otherwise alter an authoritative envelope.
    pub fn capture_snapshot(&self, rel: &Path) -> Result<(MemoryRecord, String), StoreError> {
        let full = self.confined_record_path(rel)?;
        let raw = fs::read_to_string(&full)?;
        let record = MemoryRecord::parse(&raw)?;
        Ok((record, raw))
    }

    /// Captures the mode and ownership of an existing record.
    pub fn capture_file_metadata(&self, rel: &Path) -> Result<FileMetadata, StoreError> {
        let full = self.confined_record_path(rel)?;
        Ok(FileMetadata::from_metadata(&fs::symlink_metadata(full)?))
    }

    /// Restores an exact serialized snapshot after verifying its payload hash
    /// and canonical record path. This intentionally bypasses human-text
    /// validation and is reserved for normalization disaster recovery.
    pub fn restore_exact_snapshot(
        &self,
        rel: &Path,
        serialized: &str,
        expected_sha256: &str,
    ) -> Result<(), StoreError> {
        let metadata = self.capture_file_metadata(rel)?;
        self.restore_exact_snapshot_with_metadata(rel, serialized, expected_sha256, metadata)
    }

    /// Metadata-aware exact restore used by normalization rollback/recovery.
    pub fn restore_exact_snapshot_with_metadata(
        &self,
        rel: &Path,
        serialized: &str,
        expected_sha256: &str,
        metadata: FileMetadata,
    ) -> Result<(), StoreError> {
        let actual_sha256 = serialized_hash(serialized);
        if actual_sha256 != expected_sha256 {
            return Err(StoreError::SnapshotHashMismatch {
                path: rel.display().to_string(),
                expected: expected_sha256.to_string(),
                actual: actual_sha256,
            });
        }
        let parsed = MemoryRecord::parse(serialized)?;
        let canonical = rel.to_string_lossy();
        if parsed.path != canonical {
            return Err(StoreError::SnapshotPathMismatch {
                path: canonical.to_string(),
                declared: parsed.path,
            });
        }

        let full = self.confined_record_path(rel)?;
        let previous_projection = fs::read_to_string(&full)
            .ok()
            .and_then(|raw| MemoryRecord::parse(&raw).ok())
            .map(|record| SearchProjection::from(&record));
        let next_projection = SearchProjection::from(&parsed);
        let mutation = (search_visible_path(rel)
            && previous_projection.as_ref() != Some(&next_projection))
        .then(|| SearchMutationToken::create(self, &canonical))
        .transpose()?;
        let dir = full.parent().ok_or_else(|| {
            StoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))
        })?;
        let filename = full.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid record filename")
        })?;
        atomic_write_bytes_with_metadata(
            dir,
            filename,
            serialized.as_bytes(),
            Some(metadata),
            true,
        )?;
        if let Some(mutation) = mutation {
            mutation.commit()?;
        }
        Ok(())
    }

    /// Applies an optimistic-concurrency write: fails with a conflict if the
    /// on-disk revision no longer matches `expected_revision`. Holds a
    /// narrow per-record lock across the read-check-write sequence so two
    /// concurrent writers cannot both pass the revision check before either
    /// has written (closing the TOCTOU gap optimistic concurrency alone
    /// leaves open), and appends a semantic audit journal entry recording
    /// the outcome.
    /// Applies an optimistic-concurrency write while optionally replacing the
    /// record tags. The legacy entry point below delegates with no replacement
    /// so callers that do not supply tags preserve the existing values.
    pub fn write_with_expected_revision(
        &self,
        rel: &Path,
        expected_revision: u32,
        new_content: String,
        agent: &str,
    ) -> Result<MemoryRecord, StoreError> {
        self.write_with_expected_revision_and_tags(
            rel,
            expected_revision,
            new_content,
            agent,
            None,
            None,
        )
    }

    pub fn write_with_expected_revision_and_tags(
        &self,
        rel: &Path,
        expected_revision: u32,
        new_content: String,
        agent: &str,
        replacement_tags: Option<String>,
        task: Option<TaskUpdate>,
    ) -> Result<MemoryRecord, StoreError> {
        let rel_str = rel.to_string_lossy().to_string();
        let _guard = RecordLock::acquire(self, &rel_str)?;

        let mut record = self.read_record(rel)?;
        let old_revision = record.revision;
        let old_hash: String = record.content_sha256.chars().take(12).collect();

        if record.revision != expected_revision {
            let _ = append_journal_entry(
                self,
                &JournalEntry {
                    operation: "WRITE".to_string(),
                    agent: agent.to_string(),
                    path: rel_str.clone(),
                    old_revision: Some(old_revision),
                    old_hash_prefix: old_hash,
                    new_revision: None,
                    new_hash_prefix: String::new(),
                    result: "REVISION_CONFLICT".to_string(),
                },
            );
            return Err(StoreError::RevisionConflict {
                expected: expected_revision,
                actual: record.revision,
            });
        }
        if let Some(raw_tags) = replacement_tags {
            record.tags = normalize_tags(&raw_tags);
        }
        if let Some(task) = task {
            apply_task_update(&mut record, task)?;
        }
        record.apply_write(new_content, agent);
        self.write_record_atomic(rel, &record)?;

        let new_hash: String = record.content_sha256.chars().take(12).collect();
        let _ = append_journal_entry(
            self,
            &JournalEntry {
                operation: "WRITE".to_string(),
                agent: agent.to_string(),
                path: rel_str,
                old_revision: Some(old_revision),
                old_hash_prefix: old_hash,
                new_revision: Some(record.revision),
                new_hash_prefix: new_hash,
                result: "OK".to_string(),
            },
        );

        Ok(record)
    }

    /// Moves a record from `from` to `to` via an atomic same-filesystem
    /// rename, fsyncing both parent directories. A valid envelope is rewritten
    /// after the rename so its serialized PATH always matches its location.
    pub fn move_record(&self, from: &Path, to: &Path) -> Result<(), StoreError> {
        let from_full = self.confined_record_path(from)?;
        if !from_full.is_file() {
            return Err(StoreError::NotFound(from.display().to_string()));
        }
        let to_full = self.confined_record_path(to)?;
        if to_full.exists() {
            return Err(StoreError::AlreadyExists(to.display().to_string()));
        }
        let metadata = FileMetadata::from_metadata(&fs::symlink_metadata(&from_full)?);
        let mutation = (search_visible_path(from) || search_visible_path(to))
            .then(|| {
                SearchMutationToken::create(
                    self,
                    &format!("MOVE:{}:{}", from.display(), to.display()),
                )
            })
            .transpose()?;

        fs::rename(&from_full, &to_full)?;
        if let Ok(raw) = fs::read_to_string(&to_full) {
            if let Ok(mut record) = MemoryRecord::parse(&raw) {
                record.path = to.to_string_lossy().to_string();
                let dir = to_full.parent().ok_or_else(|| {
                    StoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))
                })?;
                let filename = to_full
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "invalid record filename")
                    })?;
                atomic_write_bytes_with_metadata(
                    dir,
                    filename,
                    record.serialize().as_bytes(),
                    Some(metadata),
                    true,
                )?;
            }
        }

        if let Some(from_dir) = from_full.parent() {
            if let Ok(handle) = File::open(from_dir) {
                let _ = handle.sync_all();
            }
        }
        if let Some(to_dir) = to_full.parent() {
            if let Ok(handle) = File::open(to_dir) {
                let _ = handle.sync_all();
            }
        }
        if let Some(mutation) = mutation {
            mutation.commit()?;
        }
        Ok(())
    }

    /// Repair-only move that accepts legacy non-singular source components.
    /// It remains confined and rewrites valid envelopes to the destination.
    pub fn repair_move_record(&self, from: &Path, to: &Path) -> Result<(), StoreError> {
        let from_full = self.confined_legacy_record_path(from)?;
        let to_full = self.confined_legacy_record_path(to)?;
        if !from_full.is_file() {
            return Err(StoreError::NotFound(from.display().to_string()));
        }
        if to_full.exists() {
            return Err(StoreError::AlreadyExists(to.display().to_string()));
        }
        let metadata = FileMetadata::from_metadata(&fs::symlink_metadata(&from_full)?);
        let mutation = (search_visible_path(from) || search_visible_path(to))
            .then(|| {
                SearchMutationToken::create(
                    self,
                    &format!("REPAIR_MOVE:{}:{}", from.display(), to.display()),
                )
            })
            .transpose()?;
        fs::rename(&from_full, &to_full)?;
        if let Ok(raw) = fs::read_to_string(&to_full) {
            if let Ok(mut record) = MemoryRecord::parse(&raw) {
                record.path = to.to_string_lossy().to_string();
                let dir = to_full.parent().ok_or_else(|| {
                    StoreError::Io(io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))
                })?;
                let filename = to_full
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "invalid record filename")
                    })?;
                atomic_write_bytes_with_metadata(
                    dir,
                    filename,
                    record.serialize().as_bytes(),
                    Some(metadata),
                    true,
                )?;
            }
        }
        if let Some(mutation) = mutation {
            mutation.commit()?;
        }
        Ok(())
    }

    /// Moves `rel` into the trash namespace, preserving its original
    /// relative path beneath `trash/`, and returns the trashed path.
    pub fn trash_record(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        let rel_str = rel.to_string_lossy().to_string();
        let _guard = RecordLock::acquire(self, &rel_str)?;

        let record_before = self.read_record(rel).ok();
        let trashed = Path::new(TRASH_NAMESPACE).join(rel);
        let result = self.move_record(rel, &trashed);

        let _ = append_journal_entry(
            self,
            &JournalEntry {
                operation: "TRASH".to_string(),
                agent: "system".to_string(),
                path: rel_str,
                old_revision: record_before.as_ref().map(|r| r.revision),
                old_hash_prefix: record_before
                    .as_ref()
                    .map(|r| r.content_sha256.chars().take(12).collect())
                    .unwrap_or_default(),
                new_revision: None,
                new_hash_prefix: String::new(),
                result: if result.is_ok() { "OK" } else { "FAILED" }.to_string(),
            },
        );

        result?;
        Ok(trashed)
    }

    /// Moves `rel` back out of the trash namespace to its original path.
    pub fn restore_record(&self, rel: &Path) -> Result<(), StoreError> {
        let rel_str = rel.to_string_lossy().to_string();
        let _guard = RecordLock::acquire(self, &rel_str)?;

        let trashed = Path::new(TRASH_NAMESPACE).join(rel);
        let result = self.move_record(&trashed, rel);

        let _ = append_journal_entry(
            self,
            &JournalEntry {
                operation: "RESTORE".to_string(),
                agent: "system".to_string(),
                path: rel_str,
                old_revision: None,
                old_hash_prefix: String::new(),
                new_revision: None,
                new_hash_prefix: String::new(),
                result: if result.is_ok() { "OK" } else { "FAILED" }.to_string(),
            },
        );

        result
    }

    /// Permanently deletes a record. Only records already inside the trash
    /// namespace may be purged; this is not reversible.
    pub fn purge_record(&self, rel: &Path) -> Result<(), StoreError> {
        let mut components = rel.components();
        let first = components
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or("");
        if first != TRASH_NAMESPACE {
            return Err(StoreError::PurgeRequiresTrash(rel.display().to_string()));
        }

        let rel_str = rel.to_string_lossy().to_string();
        let _guard = RecordLock::acquire(self, &rel_str)?;

        let full = self.confined_record_path(rel)?;
        if !full.is_file() {
            return Err(StoreError::NotFound(rel.display().to_string()));
        }
        let mutation = SearchMutationToken::create(self, &format!("PURGE:{}", rel.display()))?;
        let record_before = self.read_record(rel).ok();
        let result = fs::remove_file(&full).map_err(StoreError::from);

        let _ = append_journal_entry(
            self,
            &JournalEntry {
                operation: "PURGE".to_string(),
                agent: "system".to_string(),
                path: rel_str,
                old_revision: record_before.as_ref().map(|r| r.revision),
                old_hash_prefix: record_before
                    .as_ref()
                    .map(|r| r.content_sha256.chars().take(12).collect())
                    .unwrap_or_default(),
                new_revision: None,
                new_hash_prefix: String::new(),
                result: if result.is_ok() { "OK" } else { "FAILED" }.to_string(),
            },
        );

        result?;
        mutation.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_persistent_test_{}_{}",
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
    fn writes_and_reads_a_record() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "blockchain/security/audit/REENTRANCY".to_string(),
            "agent:pi".to_string(),
            "SUMMARY".to_string(),
            vec!["security".to_string()],
            "CONTENT BODY".to_string(),
        );
        let rel = Path::new("blockchain/security/audit/REENTRANCY");
        store.write_record_atomic(rel, &record).unwrap();
        let read_back = store.read_record(rel).unwrap();
        assert_eq!(read_back, record);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_invalid_namespace() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "Bad/PATH".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "C".to_string(),
        );
        let rel = Path::new("Bad/PATH");
        let result = store.write_record_atomic(rel, &record);
        assert!(matches!(result, Err(StoreError::Path(_))));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detects_revision_conflict() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "V1".to_string(),
        );
        let rel = Path::new("a/RECORD");
        store.write_record_atomic(rel, &record).unwrap();

        let result = store.write_with_expected_revision(rel, 99, "V2".to_string(), "agent:pi");
        assert!(matches!(
            result,
            Err(StoreError::RevisionConflict {
                expected: 99,
                actual: 1
            })
        ));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn expected_revision_write_bumps_revision() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "V1".to_string(),
        );
        let rel = Path::new("a/RECORD");
        store.write_record_atomic(rel, &record).unwrap();

        let updated = store
            .write_with_expected_revision(rel, 1, "V2".to_string(), "agent:pi")
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.content, "V2");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn expected_revision_write_replaces_tags_when_supplied() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec!["existing_tag".to_string()],
            "V1".to_string(),
        );
        let rel = Path::new("a/RECORD");
        store.write_record_atomic(rel, &record).unwrap();

        let updated = store
            .write_with_expected_revision_and_tags(
                rel,
                1,
                "V2".to_string(),
                "agent:pi",
                Some("TODO_ITEM".to_string()),
                None,
            )
            .unwrap();
        assert_eq!(updated.tags, vec!["todo_item".to_string()]);
        assert_eq!(store.read_record(rel).unwrap().tags, updated.tags);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn expected_revision_write_without_tags_preserves_existing_tags() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec!["existing_tag".to_string()],
            "V1".to_string(),
        );
        let rel = Path::new("a/RECORD");
        store.write_record_atomic(rel, &record).unwrap();

        let updated = store
            .write_with_expected_revision_and_tags(rel, 1, "V2".to_string(), "agent:pi", None, None)
            .unwrap();
        assert_eq!(updated.tags, vec!["existing_tag".to_string()]);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn trash_then_restore_round_trips_the_record() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "blockchain/security/audit/REENTRANCY".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        let rel = Path::new("blockchain/security/audit/REENTRANCY");
        store.write_record_atomic(rel, &record).unwrap();

        let trashed = store.trash_record(rel).unwrap();
        assert_eq!(
            trashed,
            Path::new("trash/blockchain/security/audit/REENTRANCY")
        );
        assert!(store.read_record(rel).is_err());
        assert!(store.read_record(&trashed).is_ok());

        store.restore_record(rel).unwrap();
        assert!(store.read_record(rel).is_ok());
        assert!(store.read_record(&trashed).is_err());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn trash_missing_record_fails_with_not_found() {
        let (store, dir) = temp_store();
        let result = store.trash_record(Path::new("a/MISSING"));
        assert!(matches!(result, Err(StoreError::NotFound(_))));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn purge_removes_a_trashed_record_permanently() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "C".to_string(),
        );
        let rel = Path::new("a/RECORD");
        store.write_record_atomic(rel, &record).unwrap();
        let trashed = store.trash_record(rel).unwrap();

        store.purge_record(&trashed).unwrap();
        assert!(store.read_record(&trashed).is_err());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn purge_rejects_paths_outside_trash() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "C".to_string(),
        );
        let rel = Path::new("a/RECORD");
        store.write_record_atomic(rel, &record).unwrap();

        let result = store.purge_record(rel);
        assert!(matches!(result, Err(StoreError::PurgeRequiresTrash(_))));
        assert!(store.read_record(rel).is_ok());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn writes_enforce_0700_directories_and_0600_files() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "blockchain/security/audit/REENTRANCY".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        let rel = Path::new("blockchain/security/audit/REENTRANCY");
        store.write_record_atomic(rel, &record).unwrap();

        let root_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(root_mode, 0o700);

        let namespace_dir = dir.join("blockchain/security/audit");
        let dir_mode = fs::metadata(&namespace_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let file_path = namespace_dir.join("REENTRANCY");
        let file_mode = fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn harden_all_permissions_retroactively_fixes_predating_directories_and_files() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/b/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        let rel = Path::new("a/b/RECORD");
        store.write_record_atomic(rel, &record).unwrap();

        let loose_dir = dir.join("a/b");
        let loose_file = loose_dir.join("RECORD");
        fs::set_permissions(&loose_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&loose_file, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

        let (dirs_fixed, files_fixed) = store.harden_all_permissions().unwrap();
        assert!(dirs_fixed >= 2, "expected root + a/b to be fixed");
        assert_eq!(files_fixed, 1);

        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&loose_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&loose_file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let (dirs_fixed_again, files_fixed_again) = store.harden_all_permissions().unwrap();
        assert_eq!(dirs_fixed_again, 0);
        assert_eq!(files_fixed_again, 0);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn harden_all_permissions_skips_top_level_unit_directory() {
        let (store, dir) = temp_store();
        let unit_dir = dir.join("unit/bin");
        fs::create_dir_all(&unit_dir).unwrap();
        let executable = unit_dir.join("SOME_BINARY");
        fs::write(&executable, b"not a real binary").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let (_dirs_fixed, files_fixed) = store.harden_all_permissions().unwrap();
        assert_eq!(files_fixed, 0);
        assert_eq!(
            fs::metadata(&executable).unwrap().permissions().mode() & 0o777,
            0o700,
            "unit/ executables must retain their execute bit"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn move_record_rejects_existing_destination() {
        let (store, dir) = temp_store();
        for rel in ["a/ONE", "a/TWO"] {
            let record = MemoryRecord::new(
                rel.to_string(),
                "agent:pi".to_string(),
                "S".to_string(),
                vec![],
                "C".to_string(),
            );
            store.write_record_atomic(Path::new(rel), &record).unwrap();
        }
        let result = store.move_record(Path::new("a/ONE"), Path::new("a/TWO"));
        assert!(matches!(result, Err(StoreError::AlreadyExists(_))));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn write_record_atomic_rejects_oversized_content_outside_trash() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "x".repeat(2004),
        );
        let rel = Path::new("a/RECORD");
        let result = store.write_record_atomic(rel, &record);
        assert!(matches!(
            result,
            Err(StoreError::RecordTooLarge { tokens: 501 })
        ));
        assert!(result
            .unwrap_err()
            .to_string()
            .starts_with("RECORD_TOO_LARGE:"));
        assert!(!dir.join("a/RECORD").exists());

        let mut trashed = record.clone();
        trashed.path = "trash/a/RECORD".to_string();
        store
            .write_record_atomic(Path::new("trash/a/RECORD"), &trashed)
            .unwrap();
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn task_update_requires_fields_and_rejects_memory_status() {
        let (store, dir) = temp_store();
        let rel = Path::new("a/RECORD");
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "V1".to_string(),
        );
        store.write_record_atomic(rel, &record).unwrap();
        let missing = store.write_with_expected_revision_and_tags(
            rel,
            1,
            "V2".to_string(),
            "agent:pi",
            None,
            Some(("task".to_string(), Some("open".to_string()), None)),
        );
        assert!(matches!(missing, Err(StoreError::InvalidTask(_))));
        let not_task = store.write_with_expected_revision_and_tags(
            rel,
            1,
            "V2".to_string(),
            "agent:pi",
            None,
            Some((String::new(), Some("done".to_string()), None)),
        );
        assert!(not_task.unwrap_err().to_string().starts_with("NOT_A_TASK"));
        let task = store
            .write_with_expected_revision_and_tags(
                rel,
                1,
                "V2".to_string(),
                "agent:pi",
                None,
                Some((
                    "task".to_string(),
                    Some("Open".to_string()),
                    Some("2026-11-01".to_string()),
                )),
            )
            .unwrap();
        assert_eq!(task.status.as_deref(), Some("open"));
        let reread = store.read_record(rel).unwrap();
        assert_eq!(reread.record_type, "TASK");
        assert_eq!(reread.date.as_deref(), Some("2026-11-01"));
        let done = store
            .write_with_expected_revision_and_tags(
                rel,
                2,
                "V3".to_string(),
                "agent:pi",
                None,
                Some((String::new(), Some("done".to_string()), None)),
            )
            .unwrap();
        assert_eq!(done.status.as_deref(), Some("done"));
        assert_eq!(done.date.as_deref(), Some("2026-11-01"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_touch_persists_last_read_after_store_reopen() {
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

        let touched = store
            .read_record_with_touch(rel, "agent:reader", Some(record.revision))
            .unwrap();
        assert!(touched.last_read.is_some());
        assert_eq!(touched.last_read_by, "agent:reader");
        let raw = fs::read_to_string(dir.join(rel)).unwrap();
        assert!(raw.contains("LAST_READ_BY=agent:reader\n"));
        assert!(raw.contains("LAST_READ="));
        assert!(!raw.contains("TXN_"));

        let reopened = MemoryStore::open(&dir).unwrap();
        let persisted = reopened.read_record(rel).unwrap();
        assert_eq!(persisted.last_read, touched.last_read);
        assert_eq!(persisted.last_read_by, "agent:reader");
        let mtime = fs::metadata(dir.join(rel)).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let again = store
            .read_record_with_touch(rel, "agent:other", Some(record.revision))
            .unwrap();
        assert_eq!(again.last_read_by, "agent:reader");
        assert_eq!(
            fs::metadata(dir.join(rel)).unwrap().modified().unwrap(),
            mtime
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_touch_preserves_revision_and_rejects_stale_expected_revision() {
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

        let touched = store
            .read_record_with_touch(rel, "agent:reader", Some(record.revision))
            .unwrap();
        assert_eq!(touched.revision, record.revision);
        let conflict = store.read_record_with_touch(rel, "agent:reader", Some(record.revision + 1));
        assert!(matches!(
            conflict,
            Err(StoreError::RevisionConflict {
                expected,
                actual
            }) if expected == record.revision + 1 && actual == record.revision
        ));
        assert_eq!(store.read_record(rel).unwrap().revision, record.revision);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_touch_does_not_advance_search_generation() {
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
        let generation = store.search_generation().unwrap();

        store
            .read_record_with_touch(rel, "agent:reader", Some(record.revision))
            .unwrap();
        assert_eq!(store.search_generation().unwrap(), generation);
        assert_eq!(store.search_dirty_token_count().unwrap(), 0);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn write_record_atomic_rejects_em_dash_content() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "ALPHA \u{2014} BETA".to_string(),
        );
        let rel = Path::new("a/RECORD");
        let result = store.write_record_atomic(rel, &record);
        assert!(matches!(
            result,
            Err(StoreError::Validation(ref e)) if e.rule_id == crate::validation::RULE_EM_DASH_BANNED
        ));
        assert!(!dir.join("a/RECORD").exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn failed_revisioned_write_does_not_change_last_write_or_revision() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "V1".to_string(),
        );
        let rel = Path::new("a/RECORD");
        store.write_record_atomic(rel, &record).unwrap();
        let before = store.read_record(rel).unwrap();

        let result = store.write_with_expected_revision(rel, 1, "x".repeat(2004), "agent:pi");
        assert!(matches!(result, Err(StoreError::RecordTooLarge { .. })));

        let after = store.read_record(rel).unwrap();
        assert_eq!(after.last_write, before.last_write);
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.content, before.content);
        fs::remove_dir_all(&dir).ok();
    }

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
