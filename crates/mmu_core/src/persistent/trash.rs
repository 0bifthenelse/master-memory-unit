use super::files::{atomic_write_bytes_with_metadata, FileMetadata};
use super::generation::{search_visible_path, SearchMutationToken};
use super::journal::{append_journal_entry, JournalEntry};
use super::locks::RecordLock;
use super::{MemoryStore, StoreError, TRASH_NAMESPACE};
use crate::record::MemoryRecord;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

impl MemoryStore {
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
