use std::path::{Path, PathBuf};

/// Content-prefix markers that identify this project's memory-bearing file
/// formats (canonical records, namespace INDEX files, the persistent search
/// index, and context packs). A file starting with one of these is a memory
/// record regardless of where it lives.
pub const LEAK_MARKERS: &[&str] = &["LAST_READ=", "TYPE=SEARCH_INDEX", "TYPE=CONTEXT_PACK"];

const MAX_SCANNED_FILE_BYTES: u64 = 65_536;
const DEFAULT_MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakHit {
    pub path: PathBuf,
    pub marker: String,
}

/// Returns the default set of directories INPUT names as risk locations for
/// accidental memory-bearing files: the user's home, XDG cache/data dirs,
/// and common system temp/cache/lib locations. Missing env vars fall back
/// to their conventional defaults; nonexistent directories are filtered out
/// by the scanner itself (`scan_for_leaks` skips dirs that don't exist).
pub fn default_risk_dirs() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    let xdg_cache = std::env::var("XDG_CACHE_HOME").unwrap_or_else(|_| format!("{home}/.cache"));
    let xdg_data =
        std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share"));

    vec![
        PathBuf::from(home),
        PathBuf::from(xdg_cache),
        PathBuf::from(xdg_data),
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from("/var/cache"),
        PathBuf::from("/var/lib"),
    ]
}

fn matches_marker(content_start: &str) -> Option<&'static str> {
    LEAK_MARKERS
        .iter()
        .find(|marker| content_start.starts_with(**marker))
        .copied()
}

fn is_confined(path: &Path, confinement_root: &Path) -> bool {
    let canon_root = match std::fs::canonicalize(confinement_root) {
        Ok(p) => p,
        Err(_) => return false,
    };
    match std::fs::canonicalize(path) {
        Ok(canon_path) => canon_path.starts_with(&canon_root),
        Err(_) => false,
    }
}

fn scan_dir(dir: &Path, confinement_root: &Path, depth_remaining: usize, hits: &mut Vec<LeakHit>) {
    if depth_remaining == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        if file_type.is_symlink() {
            continue;
        }

        if file_type.is_dir() {
            scan_dir(&path, confinement_root, depth_remaining - 1, hits);
            continue;
        }

        if !file_type.is_file() {
            continue;
        }

        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() > MAX_SCANNED_FILE_BYTES {
            continue;
        }

        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };

        if let Some(marker) = matches_marker(&content) {
            if !is_confined(&path, confinement_root) {
                hits.push(LeakHit {
                    path,
                    marker: marker.to_string(),
                });
            }
        }
    }
}

/// Walks each directory in `scan_dirs` (bounded to `max_depth` levels) for
/// files whose content matches a known memory-record marker, and reports
/// any such file that does NOT resolve beneath `confinement_root`. Files
/// larger than 64KB are skipped for speed (memory records are small text
/// files by construction; anything larger cannot plausibly be a leaked
/// record produced by this project). Symlinks are never followed. Missing
/// or unreadable directories are silently skipped rather than failing the
/// whole audit.
pub fn scan_for_leaks(
    scan_dirs: &[PathBuf],
    confinement_root: &Path,
    max_depth: usize,
) -> Vec<LeakHit> {
    let mut hits = Vec::new();
    for dir in scan_dirs {
        if dir.is_dir() {
            scan_dir(dir, confinement_root, max_depth, &mut hits);
        }
    }
    hits
}

pub fn scan_default_risk_dirs(confinement_root: &Path) -> Vec<LeakHit> {
    scan_for_leaks(&default_risk_dirs(), confinement_root, DEFAULT_MAX_DEPTH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "mmu_leak_audit_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn detects_a_record_marker_file_outside_confinement_root() {
        let confinement_root = temp_dir("root");
        let outside = temp_dir("outside");
        std::fs::create_dir_all(&confinement_root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let leaked_path = outside.join("LEAKED_RECORD");
        std::fs::write(
            &leaked_path,
            "LAST_READ=NEVER\nLAST_WRITE=2026-01-01T00:00:00Z\nTYPE=MEMORY\nCONTENT_BEGIN\nx\nCONTENT_END\n",
        )
        .unwrap();

        let hits = scan_for_leaks(std::slice::from_ref(&outside), &confinement_root, 4);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, leaked_path);
        assert_eq!(hits[0].marker, "LAST_READ=");

        std::fs::remove_dir_all(&confinement_root).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn does_not_flag_marker_files_inside_the_confinement_root() {
        let confinement_root = temp_dir("root2");
        std::fs::create_dir_all(&confinement_root).unwrap();
        std::fs::write(
            confinement_root.join("RECORD"),
            "LAST_READ=NEVER\nTYPE=MEMORY\n",
        )
        .unwrap();

        let hits = scan_for_leaks(
            std::slice::from_ref(&confinement_root),
            &confinement_root,
            4,
        );
        assert!(hits.is_empty());

        std::fs::remove_dir_all(&confinement_root).ok();
    }

    #[test]
    fn ignores_files_without_a_known_marker() {
        let confinement_root = temp_dir("root3");
        let outside = temp_dir("outside3");
        std::fs::create_dir_all(&confinement_root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("NOTES.txt"), "just some unrelated text").unwrap();

        let hits = scan_for_leaks(std::slice::from_ref(&outside), &confinement_root, 4);
        assert!(hits.is_empty());

        std::fs::remove_dir_all(&confinement_root).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn detects_search_index_and_context_pack_markers() {
        let confinement_root = temp_dir("root4");
        let outside = temp_dir("outside4");
        std::fs::create_dir_all(&confinement_root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        std::fs::write(
            outside.join("SEARCH_INDEX"),
            "TYPE=SEARCH_INDEX\nPATHS_BEGIN\nPATHS_END\n",
        )
        .unwrap();
        std::fs::write(
            outside.join("PACK_ABC"),
            "TYPE=CONTEXT_PACK\nCACHE_KEY=abc\n",
        )
        .unwrap();

        let hits = scan_for_leaks(std::slice::from_ref(&outside), &confinement_root, 4);
        assert_eq!(hits.len(), 2);

        std::fs::remove_dir_all(&confinement_root).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn respects_max_depth_bound() {
        let confinement_root = temp_dir("root5");
        let outside = temp_dir("outside5");
        let nested = outside.join("a").join("b").join("c").join("d");
        std::fs::create_dir_all(&confinement_root).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("DEEP_RECORD"), "LAST_READ=NEVER\n").unwrap();

        let shallow_hits = scan_for_leaks(std::slice::from_ref(&outside), &confinement_root, 2);
        assert!(shallow_hits.is_empty());

        let deep_hits = scan_for_leaks(std::slice::from_ref(&outside), &confinement_root, 10);
        assert_eq!(deep_hits.len(), 1);

        std::fs::remove_dir_all(&confinement_root).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn skips_files_larger_than_the_scan_limit() {
        let confinement_root = temp_dir("root6");
        let outside = temp_dir("outside6");
        std::fs::create_dir_all(&confinement_root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let mut big = "LAST_READ=NEVER\n".to_string();
        big.push_str(&"x".repeat(MAX_SCANNED_FILE_BYTES as usize + 10));
        std::fs::write(outside.join("BIG_RECORD"), &big).unwrap();

        let hits = scan_for_leaks(std::slice::from_ref(&outside), &confinement_root, 4);
        assert!(hits.is_empty());

        std::fs::remove_dir_all(&confinement_root).ok();
        std::fs::remove_dir_all(&outside).ok();
    }
}
