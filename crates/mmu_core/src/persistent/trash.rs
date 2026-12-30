use super::change_log::Change;
use super::files::{atomic_write_bytes_with_metadata, FileMetadata};
use super::generation::{search_visible_path, SearchMutationToken};
use super::journal::{append_journal_entry, JournalEntry};
use super::locks::RecordLock;
use super::{read_parsed, MemoryStore, StoreError, TRASH_NAMESPACE};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

impl MemoryStore {
    /// Moves a record from `from` to `to` via an atomic same-filesystem
    /// rename. A valid envelope is rewritten after the rename so its
    /// serialized PATH always matches its location. `held` is the lock of each
    /// of the two paths that the search can see, when the caller has them.
    pub fn move_record(
        &self,
        from: &Path,
        to: &Path,
        held: Option<&RecordLock>,
    ) -> Result<(), StoreError> {
        let from_full = self.confined_record_path(from)?;
        if !from_full.is_file() {
            return Err(StoreError::NotFound(from.display().to_string()));
        }
        let to_full = self.confined_record_path(to)?;
        self.relocate(from, &from_full, to, &to_full, held)
    }

    /// Repair-only move that accepts legacy non-singular source components.
    /// It remains confined and rewrites valid envelopes to the destination.
    pub fn repair_move_record(&self, from: &Path, to: &Path) -> Result<(), StoreError> {
        let from_full = self.confined_legacy_record_path(from)?;
        let to_full = self.confined_legacy_record_path(to)?;
        if !from_full.is_file() {
            return Err(StoreError::NotFound(from.display().to_string()));
        }
        self.relocate(from, &from_full, to, &to_full, None)
    }

    fn relocate(
        &self,
        from: &Path,
        from_full: &Path,
        to: &Path,
        to_full: &Path,
        held: Option<&RecordLock>,
    ) -> Result<(), StoreError> {
        if to_full.exists() {
            return Err(StoreError::AlreadyExists(to.display().to_string()));
        }
        let parent_of = |path: &Path| -> Result<PathBuf, StoreError> {
            let no_parent = || io::Error::new(io::ErrorKind::InvalidInput, "no parent dir");
            Ok(path.parent().ok_or_else(no_parent)?.to_path_buf())
        };
        let (from_dir, to_dir) = (parent_of(from_full)?, parent_of(to_full)?);
        let filename = to_full
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid record filename")
            })?;
        let metadata = FileMetadata::from_metadata(&fs::symlink_metadata(from_full)?);
        let (from_visible, to_visible) = (search_visible_path(from), search_visible_path(to));
        let mutation = (from_visible || to_visible)
            .then(|| {
                let identity = format!("MOVE:{}:{}", from.display(), to.display());
                SearchMutationToken::create(self, &identity)
            })
            .transpose()?;

        fs::rename(from_full, to_full)?;
        let moved = read_parsed(to_full).map(|mut record| {
            record.path = to.to_string_lossy().to_string();
            record
        });
        if let Some(record) = &moved {
            let bytes = record.serialize();
            // This also syncs the folder.
            atomic_write_bytes_with_metadata(
                &to_dir,
                filename,
                bytes.as_bytes(),
                Some(metadata),
                true,
            )?;
        } else {
            sync_dir(&to_dir);
        }
        if from_dir != to_dir {
            sync_dir(&from_dir);
        }
        if let Some(mutation) = mutation {
            let mut changes = Vec::with_capacity(2);
            if from_visible {
                changes.push(Change::Cut(from));
            }
            if let Some(record) = moved.as_ref().filter(|_| to_visible) {
                changes.push(Change::Put(record));
            }
            mutation.commit(&changes, held)?;
        }
        Ok(())
    }

    /// Moves `rel` into the trash namespace, preserving its original
    /// relative path beneath `trash/`, and returns the trashed path.
    pub fn trash_record(&self, rel: &Path) -> Result<PathBuf, StoreError> {
        let rel_str = rel.to_string_lossy().to_string();
        let guard = RecordLock::acquire(self, &rel_str)?;

        let record_before = self.read_record(rel).ok();
        let trashed = Path::new(TRASH_NAMESPACE).join(rel);
        let result = self.move_record(rel, &trashed, Some(&guard));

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
        let guard = RecordLock::acquire(self, &rel_str)?;

        let trashed = Path::new(TRASH_NAMESPACE).join(rel);
        let result = self.move_record(&trashed, rel, Some(&guard));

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
        let guard = RecordLock::acquire(self, &rel_str)?;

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
        mutation.commit(&[], Some(&guard))?;
        Ok(())
    }
}
