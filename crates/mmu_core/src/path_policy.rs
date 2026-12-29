use std::path::{Path, PathBuf};

/// Classification of a path relative to the memory root and reserved
/// application directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathClassification {
    /// The memory root itself (/master/memory)
    MemoryRoot,
    /// A valid memory-data path beneath root, outside the reserved unit directory
    MemoryData,
    /// The reserved application directory (/master/memory/unit)
    ReservedUnit,
    /// A path beneath the reserved application directory
    BeneathReserved,
    /// A path that escapes the memory root via symlink or traversal
    Escape,
    /// An invalid path (malformed, traversal, etc.)
    Invalid,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PathPolicyError {
    #[error("path is the reserved application directory: {0}")]
    ReservedUnit(String),
    #[error("path is beneath the reserved application directory: {0}")]
    BeneathReserved(String),
    #[error("path escapes the memory root: {0}")]
    Escape(String),
    #[error("invalid path: {0}")]
    Invalid(String),
}

/// Centralized, reusable path-policy component that determines whether a
/// path is valid memory data, reserved application infrastructure, or
/// something else entirely. Used by every module that touches the
/// filesystem: MCP servers, search indexer, filesystem watchers, TUI
/// graph, statistics, cache operations, and scanners.
///
/// The policy enforces a hard boundary around /master/memory/unit: the
/// entire tree is classified as application infrastructure and must be
/// excluded from every memory operation, traversal, scan, watch, index,
/// search, cache, and visualization.
///
/// Classification uses canonicalized paths to prevent symlink escapes and
/// normalized prefix checks to prevent prefix-confusion attacks such as
/// /master/memory/unit-backup.
#[derive(Debug, Clone)]
pub struct PathPolicy {
    /// Confined memory root (/master/memory)
    memory_root: PathBuf,
    /// Canonical reserved application directory (/master/memory/unit)
    unit_path: PathBuf,
}

impl PathPolicy {
    /// Creates a new PathPolicy for the given memory root. The reserved
    /// unit directory is always <root>/unit.
    pub fn new(memory_root: &Path) -> Self {
        let canonical_root =
            std::fs::canonicalize(memory_root).unwrap_or_else(|_| memory_root.to_path_buf());
        let unit_path = canonical_root.join("unit");
        PathPolicy {
            memory_root: canonical_root,
            unit_path,
        }
    }

    /// Returns the memory root path.
    pub fn memory_root(&self) -> &Path {
        &self.memory_root
    }

    /// Returns the reserved application directory path.
    pub fn unit_path(&self) -> &Path {
        &self.unit_path
    }

    /// Canonicalizes `path` and classifies it. Returns `Invalid` for paths
    /// that cannot be resolved.
    pub fn classify(&self, path: &Path) -> PathClassification {
        let canonicalized = match std::fs::canonicalize(path) {
            Ok(p) => p,
            Err(_) => return PathClassification::Invalid,
        };
        self.classify_canonical(&canonicalized)
    }

    /// Classifies a path that is already known to be canonicalized.
    /// This is the core classification function.
    pub fn classify_canonical(&self, path: &Path) -> PathClassification {
        // Check if path equals the memory root
        if path == self.memory_root {
            return PathClassification::MemoryRoot;
        }

        // Check if path is beneath the memory root
        if !path.starts_with(&self.memory_root) {
            return PathClassification::Escape;
        }

        // Check reserved unit directory
        // Must check: exact match or path starts with unit_path + /
        // This avoids prefix confusion like /master/memory/unit-backup
        if path == self.unit_path {
            return PathClassification::ReservedUnit;
        }

        // Check if path starts with unit_path as a component boundary
        // unit_path has no trailing separator; starts_with checks prefix bytes
        // So we explicitly add a separator check to prevent prefix confusion
        if path.starts_with(&self.unit_path) {
            // starts_with("/master/memory/unit") matches "/master/memory/unit-backup"
            // We must verify it's either equal or has a separator after unit
            let path_str = path.to_string_lossy();
            let unit_str = self.unit_path.to_string_lossy();
            if path_str.len() > unit_str.len() {
                let after = &path_str[unit_str.len()..];
                if after.starts_with('/') || after.starts_with(std::path::MAIN_SEPARATOR) {
                    return PathClassification::BeneathReserved;
                }
                // It's something like /master/memory/unit-backup; not reserved
                return PathClassification::MemoryData;
            }
        }

        PathClassification::MemoryData
    }

    /// Returns true if the path is the reserved application directory or
    /// beneath it.
    pub fn is_reserved(&self, path: &Path) -> bool {
        matches!(
            self.classify(path),
            PathClassification::ReservedUnit | PathClassification::BeneathReserved
        )
    }

    /// Returns true if the path is valid memory data (beneath the memory
    /// root and outside the reserved application directory).
    pub fn is_valid_memory_path(&self, path: &Path) -> bool {
        self.classify(path) == PathClassification::MemoryData
    }

    /// Returns true if the path is the memory root itself.
    pub fn is_memory_root(&self, path: &Path) -> bool {
        self.classify(path) == PathClassification::MemoryRoot
    }

    /// Validates that a path is valid memory data, returning a structured
    /// error if it's reserved, escaped, or invalid.
    pub fn check_memory_path(&self, path: &Path) -> Result<(), PathPolicyError> {
        match self.classify(path) {
            PathClassification::MemoryData | PathClassification::MemoryRoot => Ok(()),
            PathClassification::ReservedUnit => {
                Err(PathPolicyError::ReservedUnit(path.display().to_string()))
            }
            PathClassification::BeneathReserved => {
                Err(PathPolicyError::BeneathReserved(path.display().to_string()))
            }
            PathClassification::Escape => Err(PathPolicyError::Escape(path.display().to_string())),
            PathClassification::Invalid => {
                Err(PathPolicyError::Invalid(path.display().to_string()))
            }
        }
    }

    /// Returns true if the directory should be watched for filesystem
    /// events. Returns false for the reserved unit directory and paths
    /// outside the memory root.
    pub fn should_watch(&self, path: &Path) -> bool {
        matches!(
            self.classify(path),
            PathClassification::MemoryRoot | PathClassification::MemoryData
        )
    }

    /// Returns true if a filesystem event for `path` should be accepted.
    /// Unlike `should_watch`, this works for paths that no longer exist
    /// (e.g., after a remove or rename-old event) by performing a lexical
    /// prefix check instead of requiring canonicalization.
    ///
    /// Accepts both absolute paths (relative to memory root) and relative
    /// paths.  For non-existent paths, requires the path to be lexically
    /// beneath the memory root (absolute) or not under reserved dirs
    /// (relative), rejects `..` traversal components, and rejects paths
    /// whose first component is `unit`, `internal`, or `trash`.
    pub fn should_watch_event(&self, path: &Path) -> bool {
        // If the path still exists, use the canonical check
        if path.exists() {
            return self.should_watch(path);
        }

        // For non-existent paths, do a lexical prefix check.
        // Accept both absolute (under memory root) and already-relative
        // paths (not under reserved dirs).
        let relative = if path.is_absolute() {
            match path.strip_prefix(&self.memory_root) {
                Ok(r) => r,
                Err(_) => return false,
            }
        } else {
            path
        };

        // Reject traversal components
        if relative
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        {
            return false;
        }

        // Reject if the first component is reserved
        if let Some(first) = relative
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
        {
            if first == "unit" || first == "internal" || first == "trash" {
                return false;
            }
        }

        true
    }

    /// Returns the relative path from the memory root. Returns None if the
    /// path is not beneath the memory root.
    pub fn relative_to_root<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.strip_prefix(&self.memory_root).ok()
    }

    /// Convenience: returns a reference to the reserved directory name for
    /// use in top-level traversal skip checks (e.g., "unit").
    pub const fn reserved_dir_name() -> &'static str {
        "unit"
    }
}

/// Fast check that does not canonicalize. Use only for pre-filtering at the
/// top level of a traversal where the path is already known to be a direct
/// child of the root. For robust checks prefer `PathPolicy::classify`.
pub fn is_top_level_reserved_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| default_skip_top_level_dirs().contains(&n))
}

/// Returns the set of top-level directory names that should be skipped
/// during traversal, search indexing, namespace listing, validation, and
/// statistics. Includes "internal" and "trash" which are operational
/// directories, and "unit" which is the reserved application directory.
pub fn default_skip_top_level_dirs() -> &'static [&'static str] {
    &["internal", "trash", "unit"]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs as unix_fs;
    use std::path::PathBuf;

    fn setup_policy() -> (PathPolicy, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_policy_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(dir.join("unit")).unwrap();
        fs::create_dir_all(dir.join("blockchain")).unwrap();
        fs::create_dir_all(dir.join("blockchain").join("security")).unwrap();
        let policy = PathPolicy::new(&dir);
        (policy, dir.clone(), dir.join("unit"))
    }

    #[test]
    fn classifies_memory_root() {
        let (policy, dir, _unit) = setup_policy();
        assert_eq!(policy.classify(&dir), PathClassification::MemoryRoot);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn classifies_valid_memory_data() {
        let (policy, dir, _unit) = setup_policy();
        let valid = dir.join("blockchain").join("security");
        assert_eq!(policy.classify(&valid), PathClassification::MemoryData);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn classifies_reserved_unit_dir() {
        let (policy, dir, unit) = setup_policy();
        assert_eq!(policy.classify(&unit), PathClassification::ReservedUnit);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn classifies_beneath_reserved() {
        let (policy, dir, unit) = setup_policy();
        let beneath = unit.join("source").join("CORE");
        fs::create_dir_all(unit.join("source")).unwrap();
        fs::write(&beneath, b"test").unwrap();
        assert_eq!(
            policy.classify(&beneath),
            PathClassification::BeneathReserved
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prefix_confusion_not_classified_as_reserved() {
        let (policy, dir, _unit) = setup_policy();
        // /master/memory/unit-backup should NOT be classified as reserved
        let prefix_confusion = dir.join("unit-backup");
        fs::create_dir_all(&prefix_confusion).unwrap();
        fs::write(prefix_confusion.join("FILE"), b"test").unwrap();
        let classified = policy.classify(&prefix_confusion);
        assert_eq!(
            classified,
            PathClassification::MemoryData,
            "prefix-confusion path must not be classified as reserved"
        );
        let child = policy.classify(&prefix_confusion.join("FILE"));
        assert_eq!(
            child,
            PathClassification::MemoryData,
            "prefix-confusion child must not be classified as reserved"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prefix_confusion_dot_segment() {
        let (policy, dir, unit) = setup_policy();
        // Try /master/memory/unit/. (should resolve to unit)
        let dot = unit.join(".");
        assert_eq!(policy.classify(&dot), PathClassification::ReservedUnit);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn symlink_into_unit_is_reserved() {
        let (policy, dir, _unit) = setup_policy();
        let symlink_target = dir.join("unit").join("bin");
        fs::create_dir_all(&symlink_target).unwrap();
        let symlink_path = dir.join("link_to_bin");
        unix_fs::symlink(&symlink_target, &symlink_path).unwrap();
        assert_eq!(
            policy.classify(&symlink_path),
            PathClassification::BeneathReserved
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn symlink_escape_is_escape() {
        let (policy, dir, _unit) = setup_policy();
        let outside =
            std::env::temp_dir().join(format!("mmu_policy_outside_{}", std::process::id()));
        fs::create_dir_all(&outside).unwrap();
        let link = dir.join("escape_link");
        unix_fs::symlink(&outside, &link).unwrap();
        assert_eq!(policy.classify(&link), PathClassification::Escape);
        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn is_reserved_checks_correctly() {
        let (policy, dir, unit) = setup_policy();
        assert!(!policy.is_reserved(&dir));
        assert!(policy.is_reserved(&unit));
        let bin_dir = unit.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        assert!(policy.is_reserved(&bin_dir));
        assert!(!policy.is_reserved(&dir.join("blockchain")));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn check_memory_path_rejects_reserved() {
        let (policy, dir, unit) = setup_policy();
        assert!(policy.check_memory_path(&dir).is_ok());
        assert!(policy.check_memory_path(&dir.join("blockchain")).is_ok());
        assert_eq!(
            policy.check_memory_path(&unit),
            Err(PathPolicyError::ReservedUnit(unit.display().to_string()))
        );
        // Create a file beneath unit so canonicalize can resolve it
        let beneath = unit.join("source");
        fs::create_dir_all(&beneath).unwrap();
        let result = policy.check_memory_path(&beneath);
        assert!(
            matches!(result, Err(PathPolicyError::BeneathReserved(_))),
            "expected BeneathReserved, got {:?}",
            result
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn should_watch_excludes_reserved() {
        let (policy, dir, unit) = setup_policy();
        assert!(policy.should_watch(&dir));
        assert!(policy.should_watch(&dir.join("blockchain")));
        assert!(!policy.should_watch(&unit));
        // Create source beneath unit so path exists
        let source_dir = unit.join("source");
        fs::create_dir_all(&source_dir).unwrap();
        assert!(!policy.should_watch(&source_dir));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn relative_to_root_works() {
        let (policy, dir, _unit) = setup_policy();
        let blockchain = dir.join("blockchain").join("security");
        let rel = policy.relative_to_root(&blockchain);
        assert_eq!(rel, Some(Path::new("blockchain/security")));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn is_top_level_reserved_dir_detects_operational_namespaces() {
        for name in default_skip_top_level_dirs() {
            assert!(is_top_level_reserved_dir(
                &Path::new("/master/memory").join(name)
            ));
        }
        assert!(!is_top_level_reserved_dir(Path::new(
            "/master/memory/blockchain"
        )));
    }

    #[test]
    fn classify_path_with_dot_segments() {
        let (ref policy, dir, _unit) = setup_policy();
        // Relative path with dot segments needs to be resolved first
        let with_dot = dir.join("blockchain/./security");
        let canonical = fs::canonicalize(&with_dot).unwrap_or(with_dot.clone());
        // After canonicalization, dot segments are resolved
        assert_eq!(policy.classify(&canonical), PathClassification::MemoryData);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reserved_dir_name_is_unit() {
        assert_eq!(PathPolicy::reserved_dir_name(), "unit");
    }

    #[test]
    fn default_skip_dirs_includes_unit() {
        let skip = default_skip_top_level_dirs();
        assert!(skip.contains(&"unit"));
        assert!(skip.contains(&"internal"));
        assert!(skip.contains(&"trash"));
    }

    #[test]
    fn should_watch_event_accepts_existing_data_path() {
        let (policy, dir, _unit) = setup_policy();
        let data = dir.join("blockchain").join("security");
        assert!(policy.should_watch_event(&data));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn should_watch_event_accepts_removed_data_path() {
        let (policy, dir, _unit) = setup_policy();
        let removed = dir.join("gone").join("RECORD");
        // Path does not exist; lexical check only
        assert!(policy.should_watch_event(&removed));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn should_watch_event_rejects_unit_traversal() {
        let (policy, dir, unit) = setup_policy();
        // Exact unit (exists); canonical check rejects
        assert!(!policy.should_watch_event(&unit));
        // Descendant of unit (does not exist); lexical check rejects
        let beneath = unit.join("source").join("FILE");
        assert!(!policy.should_watch_event(&beneath));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn should_watch_event_accepts_unit_backup() {
        let (policy, dir, _unit) = setup_policy();
        let backup = dir.join("unit-backup");
        // "unit-backup" is NOT under "unit", it's a sibling
        assert!(policy.should_watch_event(&backup));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn should_watch_event_rejects_traversal() {
        let (policy, dir, _unit) = setup_policy();
        let traversal = dir.join("..").join("etc");
        assert!(!policy.should_watch_event(&traversal));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn should_watch_event_rejects_outside_root() {
        let (policy, _dir, _unit) = setup_policy();
        let outside = Path::new("/etc/passwd");
        assert!(!policy.should_watch_event(outside));
    }

    #[test]
    fn nonexistent_path_returns_invalid() {
        let (policy, dir, _unit) = setup_policy();
        let nonexistent = dir.join("does_not_exist");
        assert_eq!(policy.classify(&nonexistent), PathClassification::Invalid);
        fs::remove_dir_all(&dir).ok();
    }
}
