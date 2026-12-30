//! The direct children of a namespace with their totals: from the search index, or from the files for the
//! trash and nested stores.
use crate::parallel::map_parallel;
use crate::path_policy::{default_skip_top_level_dirs, PathPolicy};
use crate::paths::is_valid_dir_name;
use crate::persistent::{MemoryStore, StoreError};
use crate::search::cache::SearchCache;
use crate::search::walk::{find_files, is_nested_store, read_metas};
use crate::search::PathMeta;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

const SHORT_HASH_CHARS: usize = 12;

/// One line of a listing. A folder has the totals of all records below it.
#[derive(Debug, Default)]
pub struct Row<'a> {
    pub is_dir: bool,
    pub name: &'a str,
    pub summary: &'a str,
    pub tags: &'a [String],
    pub revision: u32,
    pub bytes: u64,
    pub tokens: u64,
    pub last_write: &'a str,
    /// The first 12 characters. Empty for a folder.
    pub hash: &'a str,
    /// Direct children of a folder that are records or have records.
    pub child_count: u64,
    pub record_count: u64,
}

#[derive(Debug)]
pub struct Listing<'a> {
    pub namespace: &'a str,
    pub dir_count: usize,
    pub memory_count: usize,
    /// All records below the namespace, as `bytes` and `tokens`.
    pub record_count: u64,
    pub bytes: u64,
    pub tokens: u64,
    pub rows: BTreeMap<&'a str, Row<'a>>,
}

fn record_row<'a>(name: &'a str, meta: &'a PathMeta) -> Row<'a> {
    let hash = &meta.content_sha256;
    Row {
        is_dir: false,
        name,
        summary: &meta.summary,
        tags: &meta.tags,
        revision: meta.revision,
        bytes: meta.content_bytes,
        tokens: meta.token_estimate,
        last_write: &meta.last_write,
        hash: hash.get(..SHORT_HASH_CHARS).unwrap_or(hash),
        child_count: 0,
        record_count: 1,
    }
}

fn empty_folder(name: &str) -> Row<'_> {
    Row {
        is_dir: true,
        name,
        ..Row::default()
    }
}

/// One row for each record in `namespace` and one for each folder. `records` in path order.
/// `folders` adds folders without records.
pub fn list_children<'a>(
    records: impl Iterator<Item = &'a PathMeta>,
    namespace: &'a str,
    folders: &'a [String],
) -> Listing<'a> {
    let mut rows: BTreeMap<&str, Row> = folders
        .iter()
        .map(|name| (name.as_str(), empty_folder(name)))
        .collect();
    let (mut record_count, mut bytes, mut tokens) = (0, 0, 0);
    // In path order, all records of one child are neighbours.
    let mut last_child = None;
    for meta in records.filter(|meta| meta.is_below(Some(namespace))) {
        record_count += 1;
        bytes += meta.content_bytes;
        tokens += meta.token_estimate;
        let below = meta.path[namespace.len()..].trim_start_matches('/');
        let Some((folder, rest)) = below.split_once('/') else {
            rows.insert(below, record_row(below, meta));
            continue;
        };
        let row = rows.entry(folder).or_insert_with(|| empty_folder(folder));
        row.record_count += 1;
        row.bytes += meta.content_bytes;
        row.tokens += meta.token_estimate;
        row.last_write = row.last_write.max(&meta.last_write);
        let child = Some((folder, rest.split('/').next()));
        row.child_count += u64::from(child != last_child);
        last_child = child;
    }
    let dir_count = rows.values().filter(|row| row.is_dir).count();
    Listing {
        namespace,
        dir_count,
        memory_count: rows.len() - dir_count,
        record_count,
        bytes,
        tokens,
        rows,
    }
}

/// Names of the folders in `dir` that are namespaces. A missing folder has none.
fn read_folder_names(dir: &Path, is_root: bool) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        let is_skipped = is_root && default_skip_top_level_dirs().contains(&name.as_str());
        if !is_skipped && is_valid_dir_name(&name) && entry.file_type()?.is_dir() {
            names.push(name);
        }
    }
    Ok(names)
}

/// True for the trash, internal folders and stores inside this one: the search index leaves them out.
fn is_outside_search(store: &MemoryStore, namespace: &str) -> bool {
    let mut dir = store.root().to_path_buf();
    for (depth, name) in namespace.split('/').enumerate() {
        dir.push(name);
        if (depth == 0 && matches!(name, "trash" | "internal")) || is_nested_store(&dir) {
            return true;
        }
    }
    false
}

/// Calls `show` with the direct children of `namespace`, also in the trash and in a nested store.
pub fn with_listing<R>(
    store: &MemoryStore,
    policy: &PathPolicy,
    search: &mut SearchCache,
    namespace: &str,
    show: impl FnOnce(&Listing) -> R,
) -> Result<R, String> {
    let namespace = namespace.trim_end_matches('/');
    let text = |error: StoreError| error.to_string();
    let dir = store
        .resolve_dir_for_read(Path::new(namespace))
        .map_err(text)?;
    let folders =
        read_folder_names(&dir, namespace.is_empty()).map_err(|error| error.to_string())?;
    let (index, _, _) = search.fresh(store, policy)?;
    // Looks for a nested store only where the index has nothing: it costs a round trip per folder level.
    let is_in_index =
        namespace.is_empty() || index.records().any(|meta| meta.is_below(Some(namespace)));
    if is_in_index || !is_outside_search(store, namespace) {
        return Ok(show(&list_children(index.records(), namespace, &folders)));
    }
    let files = find_files(store, namespace, |_| true).map_err(text)?;
    let mut metas = read_metas(&files, false);
    metas.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(show(&list_children(metas.iter(), namespace, &folders)))
}

/// Deletes the `INDEX` files that programs before 0.4 wrote, also in the trash. A nested store keeps
/// its files: an older server may use it.
pub fn delete_old_index_files(store: &MemoryStore) -> Result<(), StoreError> {
    let is_own = |folder: &str| !is_nested_store(&store.root().join(folder));
    let mut files = find_files(store, "", is_own)?;
    files.append(&mut find_files(store, "trash", is_own)?);
    files.retain(|file| file.rel.rsplit('/').next() == Some("INDEX"));
    for removed in map_parallel(&files, |file| fs::remove_file(&file.full)) {
        match removed {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistent::tests::temp_store;
    use crate::record::MemoryRecord;

    #[test]
    fn lists_folders_with_their_totals_and_the_trash_from_files() {
        let (store, dir) = temp_store();
        for path in ["a/b/ONE", "a/b/TWO", "a/b_c/X", "a/TOP", "a/OLD"] {
            let record = MemoryRecord::new(
                path.to_string(),
                "agent:test".to_string(),
                "S".to_string(),
                vec![],
                "four".to_string(),
            );
            store.create_record(Path::new(path), &record).unwrap();
        }
        store.trash_record(Path::new("a/OLD")).unwrap();

        let policy = PathPolicy::new(store.root());
        let mut search = SearchCache::default();
        let mut rows_of = |namespace: &str| {
            with_listing(&store, &policy, &mut search, namespace, |listing| {
                let rows = listing.rows.values();
                rows.map(|row| (row.name.to_string(), row.child_count, row.record_count))
                    .collect::<Vec<_>>()
            })
            .unwrap()
        };
        let expected =
            [("TOP", 0, 1), ("b", 2, 2), ("b_c", 1, 1)].map(|(n, c, r)| (n.to_string(), c, r));
        assert_eq!(rows_of("a"), expected);
        assert_eq!(rows_of("trash/a"), [("OLD".to_string(), 0, 1)]);
        let files = find_files(&store, "", |_| true).unwrap();
        assert_eq!(files.len(), 4, "only records, no INDEX");
        fs::remove_dir_all(&dir).ok();
    }
}
