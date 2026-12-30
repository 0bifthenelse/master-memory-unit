use super::files::{atomic_write_bytes_with_metadata, FileMetadata};
use super::generation::{search_visible_path, SearchMutationToken, SearchProjection};
use super::{serialized_hash, MemoryStore, StoreError};
use crate::record::MemoryRecord;
use std::fs;
use std::io;
use std::path::Path;

impl MemoryStore {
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
}
