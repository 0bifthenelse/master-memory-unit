pub mod journal;
pub mod locks;

mod files;
mod generation;
mod snapshots;
#[cfg(test)]
mod tests;
mod trash;

pub use self::files::{atomic_write_bytes, FileMetadata};
use self::files::{atomic_write_bytes_with_metadata, enforce_dir_permissions, DIR_MODE};
use self::generation::{search_visible_path, SearchMutationToken, SearchProjection};
use self::journal::{append_journal_entry, JournalEntry};
use self::locks::RecordLock;
use crate::paths::{canonicalize_memory_path, confine_to_root, validate_relative_path, PathError};
use crate::record::{
    estimate_tokens, normalize_tags, validate_task_fields, MemoryRecord, RecordError,
    MAX_RECORD_TOKENS,
};
use crate::validation::{validate_record_fields, ValidationError};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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

fn parse_read_record(
    full: &Path,
    relative: &str,
    expected_revision: Option<u32>,
) -> Result<MemoryRecord, StoreError> {
    let raw = fs::read_to_string(full)?;
    let record = MemoryRecord::parse(&raw)?;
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
            path: relative.to_string(),
            declared: record.path,
        });
    }
    validate_record_fields(&record.path, &record.summary, &record.content).map_err(Box::new)?;
    Ok(record)
}

fn read_within_interval(record: &MemoryRecord) -> bool {
    record
        .last_read
        .as_deref()
        .and_then(|raw| {
            time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339).ok()
        })
        .is_some_and(|at| {
            (time::OffsetDateTime::now_utc() - at).whole_seconds() < READ_TOUCH_INTERVAL_SECONDS
        })
}

fn serialized_hash(serialized: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub struct MemoryStore {
    root: PathBuf,
    canonical_root: PathBuf,
    unit_root: PathBuf,
}

impl MemoryStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let _ = fs::set_permissions(&root, fs::Permissions::from_mode(DIR_MODE));
        let canonical_root = fs::canonicalize(&root)?;
        let unit_root = canonical_root.join("unit");
        Ok(MemoryStore {
            root,
            canonical_root,
            unit_root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Canonical path of the memory root, resolved once at open time.
    pub fn canonical_root(&self) -> &Path {
        &self.canonical_root
    }

    fn confine(&self, candidate: &Path) -> Result<PathBuf, StoreError> {
        let full = confine_to_root(&self.canonical_root, candidate)?;
        if full.starts_with(self.unit_root.as_path()) {
            return Err(StoreError::Path(PathError::Reserved));
        }
        Ok(full)
    }

    fn confined_record_path(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        validate_relative_path(rel, true)?;
        let candidate = self.root.join(rel);
        let full = self.confine(&candidate)?;
        if let Some(parent) = candidate.parent() {
            fs::create_dir_all(parent)?;
            enforce_dir_permissions(&self.root, parent);
        }
        Ok(full)
    }

    /// Validates and confines a record path for reading without creating
    /// directories or changing permissions.
    fn record_path_for_read(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        validate_relative_path(rel, true)?;
        self.confine(&self.root.join(rel))
    }

    fn confined_legacy_record_path(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        canonicalize_memory_path(rel, true)?;
        let candidate = self.root.join(rel);
        let full = self.confine(&candidate)?;
        if let Some(parent) = candidate.parent() {
            fs::create_dir_all(parent)?;
            enforce_dir_permissions(&self.root, parent);
        }
        Ok(full)
    }

    /// Confines a directory-namespace path (may be empty for the store root)
    /// without creating it or changing permissions.
    pub fn resolve_dir_for_read(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        if rel.as_os_str().is_empty() {
            return Ok(self.root.clone());
        }
        validate_relative_path(rel, false)?;
        self.confine(&self.root.join(rel))
    }

    /// Confines a directory-namespace path (may be empty for the store root),
    /// creating the directory when it is missing.
    pub fn resolve_dir(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        if rel.as_os_str().is_empty() {
            return Ok(self.root.clone());
        }
        validate_relative_path(rel, false)?;
        let candidate = self.root.join(rel);
        let full = self.confine(&candidate)?;
        fs::create_dir_all(&candidate)?;
        enforce_dir_permissions(&self.root, &candidate);
        Ok(full)
    }

    pub fn read_record(&self, rel: &Path) -> Result<MemoryRecord, StoreError> {
        let full = self.record_path_for_read(rel)?;
        if !full.is_file() {
            return Err(StoreError::NotFound(rel.display().to_string()));
        }
        let raw = fs::read_to_string(&full)?;
        Ok(MemoryRecord::parse(&raw)?)
    }

    /// Reads a record and, when its read receipt is missing or stale,
    /// durably updates only that receipt.
    ///
    /// The record is read and parsed without a lock: replacement by rename
    /// always yields one whole version. Only when `LAST_READ` is absent or
    /// older than one hour does the call take the per-record lock, read again
    /// under it, and rewrite the record through the metadata-checked atomic
    /// replacement used by normal writes. When another writer holds the lock,
    /// the unlocked read is returned unchanged. The read receipt does not
    /// alter the search projection, so this path never creates a search
    /// mutation token or advances the search generation. It is intentionally
    /// not fsynced: losing the very last touch update to a crash is
    /// acceptable because the record content and revision are unaffected.
    pub fn read_record_with_touch(
        &self,
        rel: &Path,
        agent: &str,
        expected_revision: Option<u32>,
    ) -> Result<MemoryRecord, StoreError> {
        let relative = rel.to_string_lossy().to_string();
        let full = self.record_path_for_read(rel)?;
        if !full.is_file() {
            return Err(StoreError::NotFound(relative));
        }
        let record = parse_read_record(&full, &relative, expected_revision)?;
        if read_within_interval(&record) {
            return Ok(record);
        }
        let _guard = match RecordLock::acquire(self, &relative) {
            Ok(guard) => guard,
            Err(StoreError::Locked(_)) => return Ok(record),
            Err(error) => return Err(error),
        };
        let mut record = parse_read_record(&full, &relative, expected_revision)?;
        if read_within_interval(&record) {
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
}
