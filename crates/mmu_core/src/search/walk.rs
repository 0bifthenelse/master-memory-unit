//! Finds the record files of a store and reads them, many at a time.
use super::PathMeta;
use crate::parallel::map_parallel;
use crate::path_policy::default_skip_top_level_dirs;
use crate::persistent::{MemoryStore, StoreError};
use crate::record::MemoryRecord;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(crate) struct FoundFile {
    pub full: PathBuf,
    /// Path below the store root, with `/` between the names.
    pub rel: String,
}

/// The direct children of one folder. Folders are relative paths.
#[derive(Default)]
struct FolderContent {
    folders: Vec<String>,
    files: Vec<FoundFile>,
}

fn join_names(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// True for the root folder of a memory store. An ordinary folder may have a child named `internal`.
pub(crate) fn is_nested_store(dir: &Path) -> bool {
    dir.join("internal/search/SEARCH_GENERATION").is_file()
}

/// Leaves out symlinks, reserved folders of the store root and of a nested store, and wrong folder names.
fn list_folder(root: &Path, rel: &str) -> io::Result<FolderContent> {
    let dir = root.join(rel);
    let mut content = FolderContent::default();
    let mut names = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_string();
        if file_type.is_file() {
            content.files.push(FoundFile {
                full: entry.path(),
                rel: join_names(rel, &name),
            });
        } else if file_type.is_dir() && crate::paths::is_valid_dir_name(&name) {
            names.push(name);
        }
    }
    let skipped: &[&str] = if rel.is_empty() {
        default_skip_top_level_dirs()
    } else if names.iter().any(|name| name == "internal") && is_nested_store(&dir) {
        &["internal", "trash"]
    } else {
        &[]
    };
    names.retain(|name| !skipped.contains(&name.as_str()));
    content.folders = names.iter().map(|name| join_names(rel, name)).collect();
    Ok(content)
}

/// All regular files below `start` (relative, empty for the root), folder level by folder level.
/// `keep_folder` gets the relative path of each folder and decides whether to enter it.
/// A missing `start` has no files.
pub(crate) fn find_files(
    store: &MemoryStore,
    start: &str,
    keep_folder: impl Fn(&str) -> bool + Sync,
) -> Result<Vec<FoundFile>, StoreError> {
    let list = |rel: &String| {
        let mut content = list_folder(store.root(), rel)?;
        content.folders.retain(|folder| keep_folder(folder));
        Ok::<_, io::Error>(content)
    };
    let first = match list(&start.to_string()) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let mut files = first.files;
    let mut level = first.folders;
    while !level.is_empty() {
        let mut next_level = Vec::new();
        for content in map_parallel(&level, list) {
            let mut content = content?;
            files.append(&mut content.files);
            next_level.append(&mut content.folders);
        }
        level = next_level;
    }
    Ok(files)
}

/// The records in `files`. Leaves out `INDEX`, wrong names, unreadable and damaged files.
/// `needs_own_path` also leaves out records whose `PATH` is another one: they belong to a nested store.
pub(crate) fn read_metas(files: &[FoundFile], needs_own_path: bool) -> Vec<PathMeta> {
    let read = |file: &FoundFile| {
        let name = file.rel.rsplit('/').next()?;
        if name == "INDEX" || !crate::paths::is_valid_file_name(name) {
            return None;
        }
        let record = MemoryRecord::parse(&fs::read_to_string(&file.full).ok()?).ok()?;
        (!needs_own_path || record.path == file.rel)
            .then(|| PathMeta::from_record(&file.rel, &record))
    };
    map_parallel(files, read).into_iter().flatten().collect()
}
