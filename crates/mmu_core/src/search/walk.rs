use super::{PathMeta, SearchIndex};
use crate::path_policy::PathPolicy;
use crate::persistent::StoreError;
use crate::record::MemoryRecord;
use std::path::Path;

/// Walks records using PathPolicy for exclusion. Skips directories that
/// are classified as reserved or beneath reserved before recursing.
pub(super) fn walk_records(
    root: &Path,
    dir: &Path,
    policy: &PathPolicy,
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
            walk_records(root, &entry.path(), policy, false, index)?;
        } else if file_type.is_file() {
            if name == "INDEX" || !crate::paths::is_valid_file_name(&name) {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(&entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            let raw = match std::fs::read_to_string(entry.path()) {
                Ok(raw) => raw,
                Err(_) => continue,
            };
            let record = match MemoryRecord::parse(&raw) {
                Ok(r) => r,
                Err(_) => continue,
            };
            // A record of another store inside this folder. memory_read refuses it, too.
            if record.path != rel {
                continue;
            }
            index.insert(PathMeta::from_record(&rel, &record));
        }
    }
    Ok(())
}
