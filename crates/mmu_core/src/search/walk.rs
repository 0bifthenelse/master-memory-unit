use super::SearchIndex;
use crate::persistent::StoreError;
use crate::record::MemoryRecord;
use std::path::Path;

pub(super) fn walk_records(
    root: &Path,
    dir: &Path,
    skip_top_level: &[&str],
    is_top_level: bool,
    index: &mut SearchIndex,
) -> Result<(), StoreError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_string();

        if file_type.is_dir() {
            if is_top_level && skip_top_level.contains(&name.as_str()) {
                continue;
            }
            if !crate::paths::is_valid_dir_name(&name) {
                continue;
            }
            walk_records(root, &entry.path(), skip_top_level, false, index)?;
        } else if file_type.is_file() {
            if name == "INDEX" || !crate::paths::is_valid_file_name(&name) {
                continue;
            }
            let raw = match std::fs::read_to_string(entry.path()) {
                Ok(raw) => raw,
                Err(_) => continue,
            };
            let record = match MemoryRecord::parse(&raw) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let rel = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(&entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            index.index_record(&rel, &record);
        }
    }
    Ok(())
}

/// Walks records using PathPolicy for exclusion. Skips directories that
/// are classified as reserved or beneath reserved before recursing.
pub(super) fn walk_records_with_policy(
    root: &Path,
    dir: &Path,
    policy: &crate::path_policy::PathPolicy,
    is_top_level: bool,
    index: &mut SearchIndex,
) -> Result<(), StoreError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_string();

        if file_type.is_dir() {
            if is_top_level && crate::path_policy::is_top_level_reserved_dir(&entry.path()) {
                continue;
            }
            if !crate::paths::is_valid_dir_name(&name) {
                continue;
            }
            // Also check via PathPolicy canonical classification
            if !policy.should_watch(&entry.path()) {
                continue;
            }
            walk_records_with_policy(root, &entry.path(), policy, false, index)?;
        } else if file_type.is_file() {
            if name == "INDEX" || !crate::paths::is_valid_file_name(&name) {
                continue;
            }
            let raw = match std::fs::read_to_string(entry.path()) {
                Ok(raw) => raw,
                Err(_) => continue,
            };
            let record = match MemoryRecord::parse(&raw) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let rel = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(&entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            index.index_record(&rel, &record);
        }
    }
    Ok(())
}
