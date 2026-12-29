use crate::paths::{is_valid_dir_name, is_valid_file_name};
use crate::persistent::{atomic_write_bytes, MemoryStore, StoreError};
use crate::record::{now_rfc3339, MemoryRecord};
use std::path::{Path, PathBuf};

pub const INDEX_FILE_NAME: &str = "INDEX";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    Memory,
}

impl EntryKind {
    fn as_str(&self) -> &'static str {
        match self {
            EntryKind::Dir => "DIR",
            EntryKind::Memory => "MEMORY",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "DIR" => Some(EntryKind::Dir),
            "MEMORY" => Some(EntryKind::Memory),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub kind: EntryKind,
    pub name: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub child_count: u64,
    pub recursive_record_count: u64,
    pub content_bytes: u64,
    pub token_estimate: u64,
    pub revision: u32,
    pub last_write: String,
    pub hash_prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexFile {
    pub last_read: Option<String>,
    pub last_write: String,
    pub namespace: String,
    pub parent_namespace: Option<String>,
    pub direct_dir_count: u64,
    pub direct_memory_count: u64,
    pub recursive_memory_count: u64,
    pub recursive_bytes: u64,
    pub recursive_tokens: u64,
    pub entries: Vec<IndexEntry>,
}

impl IndexFile {
    pub fn serialize(&self) -> String {
        let last_read = self
            .last_read
            .clone()
            .unwrap_or_else(|| "NEVER".to_string());
        let parent = self.parent_namespace.clone().unwrap_or_default();
        let mut out = format!(
            "LAST_READ={last_read}\n\
             LAST_WRITE={last_write}\n\
             TYPE=INDEX\n\
             NAMESPACE={namespace}\n\
             PARENT_NAMESPACE={parent}\n\
             DIRECT_DIR_COUNT={direct_dir_count}\n\
             DIRECT_MEMORY_COUNT={direct_memory_count}\n\
             RECURSIVE_MEMORY_COUNT={recursive_memory_count}\n\
             RECURSIVE_BYTES={recursive_bytes}\n\
             RECURSIVE_TOKENS={recursive_tokens}\n\
             ENTRIES_BEGIN\n",
            last_read = last_read,
            last_write = self.last_write,
            namespace = self.namespace,
            parent = parent,
            direct_dir_count = self.direct_dir_count,
            direct_memory_count = self.direct_memory_count,
            recursive_memory_count = self.recursive_memory_count,
            recursive_bytes = self.recursive_bytes,
            recursive_tokens = self.recursive_tokens,
        );
        for entry in &self.entries {
            out.push_str(&format!(
                "{kind}\t{name}\t{revision:08}\t{bytes}\t{tokens}\t{recursive}\t{children}\t{last_write}\t{hash}\t{tags}\t{summary}\n",
                kind = entry.kind.as_str(),
                name = entry.name,
                revision = entry.revision,
                bytes = entry.content_bytes,
                tokens = entry.token_estimate,
                recursive = entry.recursive_record_count,
                children = entry.child_count,
                last_write = entry.last_write,
                hash = entry.hash_prefix,
                tags = entry.tags.join(","),
                summary = entry.summary,
            ));
        }
        out.push_str("ENTRIES_END\n");
        out
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (header, entries_block) = raw.split_once("ENTRIES_BEGIN\n")?;
        let entries_block = entries_block.strip_suffix("ENTRIES_END\n")?;

        let mut last_read = None;
        let mut last_write = String::new();
        let mut namespace = String::new();
        let mut parent_namespace: Option<String> = None;
        let mut direct_dir_count = 0u64;
        let mut direct_memory_count = 0u64;
        let mut recursive_memory_count = 0u64;
        let mut recursive_bytes = 0u64;
        let mut recursive_tokens = 0u64;

        for line in header.lines() {
            let (key, value) = line.split_once('=')?;
            match key {
                "LAST_READ" => {
                    last_read = if value == "NEVER" {
                        None
                    } else {
                        Some(value.to_string())
                    }
                }
                "LAST_WRITE" => last_write = value.to_string(),
                "NAMESPACE" => namespace = value.to_string(),
                "PARENT_NAMESPACE" => {
                    parent_namespace = if value.is_empty() {
                        None
                    } else {
                        Some(value.to_string())
                    }
                }
                "DIRECT_DIR_COUNT" => direct_dir_count = value.parse().ok()?,
                "DIRECT_MEMORY_COUNT" => direct_memory_count = value.parse().ok()?,
                "RECURSIVE_MEMORY_COUNT" => recursive_memory_count = value.parse().ok()?,
                "RECURSIVE_BYTES" => recursive_bytes = value.parse().ok()?,
                "RECURSIVE_TOKENS" => recursive_tokens = value.parse().ok()?,
                "TYPE" => {}
                _ => {}
            }
        }

        let mut entries = Vec::new();
        for line in entries_block.lines() {
            if line.is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.splitn(11, '\t').collect();
            if fields.len() != 11 {
                return None;
            }
            let kind = EntryKind::parse(fields[0])?;
            entries.push(IndexEntry {
                kind,
                name: fields[1].to_string(),
                revision: fields[2].parse().ok()?,
                content_bytes: fields[3].parse().ok()?,
                token_estimate: fields[4].parse().ok()?,
                recursive_record_count: fields[5].parse().ok()?,
                child_count: fields[6].parse().ok()?,
                last_write: fields[7].to_string(),
                hash_prefix: fields[8].to_string(),
                tags: if fields[9].is_empty() {
                    Vec::new()
                } else {
                    fields[9].split(',').map(|s| s.to_string()).collect()
                },
                summary: fields[10].to_string(),
            });
        }

        Some(IndexFile {
            last_read,
            last_write,
            namespace,
            parent_namespace,
            direct_dir_count,
            direct_memory_count,
            recursive_memory_count,
            recursive_bytes,
            recursive_tokens,
            entries,
        })
    }
}

fn namespace_string(rel_dir: &Path) -> String {
    rel_dir.to_string_lossy().replace('\\', "/")
}

fn parent_namespace_string(rel_dir: &Path) -> Option<String> {
    if rel_dir.as_os_str().is_empty() {
        return None;
    }
    Some(rel_dir.parent().map(namespace_string).unwrap_or_default())
}

fn read_index_file(dir: &Path) -> Option<IndexFile> {
    let raw = std::fs::read_to_string(dir.join(INDEX_FILE_NAME)).ok()?;
    IndexFile::parse(&raw)
}

/// Regenerates the INDEX for `rel_dir` from its direct children only: memory
/// records are read directly, subdirectory aggregates come from each
/// subdirectory's already-current INDEX file rather than a recursive scan.
pub fn regenerate_index(store: &MemoryStore, rel_dir: &Path) -> Result<IndexFile, StoreError> {
    let dir_path = store.resolve_dir(rel_dir)?;

    let mut entries = Vec::new();
    let mut direct_dir_count = 0u64;
    let mut direct_memory_count = 0u64;
    let mut recursive_memory_count = 0u64;
    let mut recursive_bytes = 0u64;
    let mut recursive_tokens = 0u64;
    let mut latest_write = String::new();

    for entry in std::fs::read_dir(&dir_path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_string();

        if file_type.is_dir() {
            if rel_dir.as_os_str().is_empty()
                && crate::path_policy::default_skip_top_level_dirs().contains(&name.as_str())
            {
                continue;
            }
            if !is_valid_dir_name(&name) {
                continue;
            }
            direct_dir_count += 1;
            let child_index = read_index_file(&entry.path());
            let (recursive_count, bytes, tokens, last_write, direct_children) = match &child_index {
                Some(idx) => (
                    idx.recursive_memory_count,
                    idx.recursive_bytes,
                    idx.recursive_tokens,
                    idx.last_write.clone(),
                    idx.direct_dir_count + idx.direct_memory_count,
                ),
                None => (0, 0, 0, now_rfc3339(), 0),
            };
            recursive_memory_count += recursive_count;
            recursive_bytes += bytes;
            recursive_tokens += tokens;
            if last_write > latest_write {
                latest_write = last_write.clone();
            }
            entries.push(IndexEntry {
                kind: EntryKind::Dir,
                name,
                summary: String::new(),
                tags: Vec::new(),
                child_count: direct_children,
                recursive_record_count: recursive_count,
                content_bytes: bytes,
                token_estimate: tokens,
                revision: 0,
                last_write,
                hash_prefix: String::new(),
            });
        } else if file_type.is_file() {
            if name == INDEX_FILE_NAME || !is_valid_file_name(&name) {
                continue;
            }
            let raw = std::fs::read_to_string(entry.path())?;
            let record = match MemoryRecord::parse(&raw) {
                Ok(r) => r,
                Err(_) => continue,
            };
            direct_memory_count += 1;
            recursive_memory_count += 1;
            recursive_bytes += record.content_bytes;
            recursive_tokens += record.token_estimate;
            if record.last_write > latest_write {
                latest_write = record.last_write.clone();
            }
            let hash_prefix = record.content_sha256.chars().take(12).collect();
            entries.push(IndexEntry {
                kind: EntryKind::Memory,
                name,
                summary: record.summary,
                tags: record.tags,
                child_count: 0,
                recursive_record_count: 1,
                content_bytes: record.content_bytes,
                token_estimate: record.token_estimate,
                revision: record.revision,
                last_write: record.last_write,
                hash_prefix,
            });
        }
    }

    entries.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));

    if latest_write.is_empty() {
        latest_write = now_rfc3339();
    }

    let namespace = namespace_string(rel_dir);
    let parent_namespace = parent_namespace_string(rel_dir);

    let index = IndexFile {
        last_read: None,
        last_write: latest_write,
        namespace,
        parent_namespace,
        direct_dir_count,
        direct_memory_count,
        recursive_memory_count,
        recursive_bytes,
        recursive_tokens,
        entries,
    };

    atomic_write_bytes(&dir_path, INDEX_FILE_NAME, index.serialize().as_bytes())?;

    Ok(index)
}

/// Regenerates `rel_dir`'s INDEX, then walks upward regenerating each
/// ancestor's INDEX so aggregates stay consistent without a full tree scan.
pub fn update_index_and_ancestors(store: &MemoryStore, rel_dir: &Path) -> Result<(), StoreError> {
    regenerate_index(store, rel_dir)?;

    let mut current: PathBuf = rel_dir.to_path_buf();
    while let Some(parent) = current.parent() {
        regenerate_index(store, parent)?;
        if parent.as_os_str().is_empty() {
            break;
        }
        current = parent.to_path_buf();
    }

    Ok(())
}

fn record_entry(name: String, record: MemoryRecord) -> IndexEntry {
    IndexEntry {
        kind: EntryKind::Memory,
        name,
        hash_prefix: record.content_sha256.chars().take(12).collect(),
        summary: record.summary,
        tags: record.tags,
        child_count: 0,
        recursive_record_count: 1,
        content_bytes: record.content_bytes,
        token_estimate: record.token_estimate,
        revision: record.revision,
        last_write: record.last_write,
    }
}

fn dir_entry(name: String, child: &IndexFile) -> IndexEntry {
    IndexEntry {
        kind: EntryKind::Dir,
        name,
        summary: String::new(),
        tags: Vec::new(),
        child_count: child.direct_dir_count + child.direct_memory_count,
        recursive_record_count: child.recursive_memory_count,
        content_bytes: child.recursive_bytes,
        token_estimate: child.recursive_tokens,
        revision: 0,
        last_write: child.last_write.clone(),
        hash_prefix: String::new(),
    }
}

/// Recomputes aggregates from entries exactly like `regenerate_index`.
fn recompute_aggregates(index: &mut IndexFile) {
    index
        .entries
        .sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    index.last_read = None;
    index.direct_dir_count = 0;
    index.direct_memory_count = 0;
    index.recursive_memory_count = 0;
    index.recursive_bytes = 0;
    index.recursive_tokens = 0;
    let mut latest = String::new();
    for entry in &index.entries {
        match entry.kind {
            EntryKind::Dir => index.direct_dir_count += 1,
            EntryKind::Memory => index.direct_memory_count += 1,
        }
        index.recursive_memory_count += entry.recursive_record_count;
        index.recursive_bytes += entry.content_bytes;
        index.recursive_tokens += entry.token_estimate;
        if entry.last_write > latest {
            latest = entry.last_write.clone();
        }
    }
    index.last_write = if latest.is_empty() {
        now_rfc3339()
    } else {
        latest
    };
}

/// Updates the INDEX of one record's directory and every ancestor in place,
/// touching only the changed entry per level. Falls back to regeneration when
/// an INDEX is missing, malformed, or would become empty.
pub fn update_index_for_record(store: &MemoryStore, rel_record: &Path) -> Result<(), StoreError> {
    let parent = rel_record.parent().unwrap_or(Path::new(""));
    let Some(name) = rel_record.file_name().and_then(|n| n.to_str()) else {
        return update_index_and_ancestors(store, parent);
    };
    let dir_path = store.resolve_dir(parent)?;
    let Some(mut index) = read_index_file(&dir_path) else {
        return update_index_and_ancestors(store, parent);
    };
    index.entries.retain(|entry| entry.name != name);
    if let Some(record) = std::fs::read_to_string(dir_path.join(name))
        .ok()
        .and_then(|raw| MemoryRecord::parse(&raw).ok())
    {
        index.entries.push(record_entry(name.to_string(), record));
    }
    if index.entries.is_empty() {
        return update_index_and_ancestors(store, parent);
    }
    recompute_aggregates(&mut index);
    atomic_write_bytes(&dir_path, INDEX_FILE_NAME, index.serialize().as_bytes())?;

    let mut child: PathBuf = parent.to_path_buf();
    let mut child_index = index;
    while let Some(ancestor) = child.parent() {
        let ancestor = ancestor.to_path_buf();
        let ancestor_path = store.resolve_dir(&ancestor)?;
        let child_name = child
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        child_index = match read_index_file(&ancestor_path) {
            Some(mut ancestor_index) => {
                ancestor_index
                    .entries
                    .retain(|entry| entry.name != child_name);
                let skipped = ancestor.as_os_str().is_empty()
                    && crate::path_policy::default_skip_top_level_dirs()
                        .contains(&child_name.as_str());
                if !skipped && is_valid_dir_name(&child_name) {
                    ancestor_index
                        .entries
                        .push(dir_entry(child_name, &child_index));
                }
                recompute_aggregates(&mut ancestor_index);
                atomic_write_bytes(
                    &ancestor_path,
                    INDEX_FILE_NAME,
                    ancestor_index.serialize().as_bytes(),
                )?;
                ancestor_index
            }
            None => regenerate_index(store, &ancestor)?,
        };
        if ancestor.as_os_str().is_empty() {
            break;
        }
        child = ancestor;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::MemoryRecord;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_index_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    #[test]
    fn incremental_update_matches_regeneration() {
        let (store, dir) = temp_store();
        let write = |path: &str, content: &str| {
            let record = MemoryRecord::new(
                path.to_string(),
                "agent:pi".to_string(),
                "S".to_string(),
                vec!["t".to_string()],
                content.to_string(),
            );
            store.write_record_atomic(Path::new(path), &record).unwrap();
            update_index_for_record(&store, Path::new(path)).unwrap();
        };
        write("a/b/ONE", "1");
        write("a/b/TWO", "22");
        write("a/c/THREE", "333");
        write("a/b/ONE", "4444");
        store
            .move_record(Path::new("a/b/TWO"), Path::new("a/c/TWO"))
            .unwrap();
        update_index_for_record(&store, Path::new("a/b/TWO")).unwrap();
        update_index_for_record(&store, Path::new("a/c/TWO")).unwrap();
        store.trash_record(Path::new("a/c/THREE")).unwrap();
        update_index_for_record(&store, Path::new("a/c/THREE")).unwrap();
        for rel in ["a/b", "a/c", "a", ""] {
            let on_disk = std::fs::read_to_string(dir.join(rel).join(INDEX_FILE_NAME)).unwrap();
            let regenerated = regenerate_index(&store, Path::new(rel)).unwrap();
            assert_eq!(
                on_disk,
                regenerated.serialize(),
                "INDEX mismatch at '{rel}'"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn index_round_trips_through_serialize_and_parse() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "blockchain/security/audit/REENTRANCY".to_string(),
            "agent:pi".to_string(),
            "REENTRANCY NOTES".to_string(),
            vec!["security".to_string()],
            "CONTENT".to_string(),
        );
        store
            .write_record_atomic(Path::new("blockchain/security/audit/REENTRANCY"), &record)
            .unwrap();

        let index = regenerate_index(&store, Path::new("blockchain/security/audit")).unwrap();
        let serialized = index.serialize();
        let parsed = IndexFile::parse(&serialized).unwrap();
        assert_eq!(parsed, index);
        assert_eq!(index.direct_memory_count, 1);
        assert_eq!(index.entries[0].name, "REENTRANCY");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn entries_are_sorted_bytewise_by_name() {
        let (store, dir) = temp_store();
        for name in ["ZEBRA", "ALPHA", "MID"] {
            let record = MemoryRecord::new(
                format!("namespace/{name}"),
                "agent:pi".to_string(),
                "S".to_string(),
                vec![],
                "C".to_string(),
            );
            store
                .write_record_atomic(Path::new(&format!("namespace/{name}")), &record)
                .unwrap();
        }
        let index = regenerate_index(&store, Path::new("namespace")).unwrap();
        let names: Vec<&str> = index.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["ALPHA", "MID", "ZEBRA"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ancestor_aggregates_update_without_full_rescan() {
        let (store, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/b/c/RECORD".to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "HELLO WORLD".to_string(),
        );
        store
            .write_record_atomic(Path::new("a/b/c/RECORD"), &record)
            .unwrap();

        update_index_and_ancestors(&store, Path::new("a/b/c")).unwrap();

        let root_index = regenerate_index(&store, Path::new("")).unwrap();
        assert_eq!(root_index.recursive_memory_count, 1);
        assert_eq!(root_index.recursive_bytes, "HELLO WORLD".len() as u64);

        let a_index = read_index_file(&store.resolve_dir(Path::new("a")).unwrap()).unwrap();
        assert_eq!(a_index.recursive_memory_count, 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn root_aggregates_exclude_operational_namespaces() {
        let (store, dir) = temp_store();
        for path in ["development/ACTIVE", "trash/backup/OLD"] {
            let record = MemoryRecord::new(
                path.to_string(),
                "agent:pi".to_string(),
                "S".to_string(),
                vec![],
                "HELLO".to_string(),
            );
            store.write_record_atomic(Path::new(path), &record).unwrap();
            update_index_and_ancestors(&store, Path::new(path).parent().unwrap()).unwrap();
        }

        let root_index = regenerate_index(&store, Path::new("")).unwrap();
        assert_eq!(root_index.recursive_memory_count, 1);
        assert_eq!(root_index.recursive_bytes, 5);
        assert_eq!(
            root_index
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["development"]
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
