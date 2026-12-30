//! `memory_list` and `memory_get_index`: the direct children of a namespace.
use crate::arguments::arg_str;
use crate::maintenance::is_nested_store;
use mmu_core::{aggregate_index, EntryKind, IndexEntry, IndexFile, SearchIndex};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

impl crate::McpHandler {
    pub(crate) fn tool_memory_list(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        if self.is_outside_search(&namespace) {
            let index =
                aggregate_index(&self.store, Path::new(&namespace)).map_err(|e| e.to_string())?;
            return Ok(index_answer(&index));
        }
        let dir = self
            .store
            .resolve_dir_for_read(Path::new(&namespace))
            .map_err(|e| e.to_string())?;
        let folders = read_folder_names(&dir, namespace.is_empty()).map_err(|e| e.to_string())?;
        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;
        Ok(list_children(index, &namespace, &folders))
    }

    pub(crate) fn tool_memory_get_index(&self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        self.check_namespace_not_reserved(&namespace)?;
        let dir = self
            .store
            .resolve_dir_for_read(Path::new(&namespace))
            .map_err(|e| e.to_string())?;
        let raw = fs::read_to_string(dir.join("INDEX"))
            .map_err(|_| format!("no INDEX at namespace '{namespace}'"))?;
        let index = IndexFile::parse(&raw).ok_or("malformed INDEX file")?;
        Ok(index_answer(&index))
    }

    /// True for the trash, internal folders and stores inside this one: the search index leaves them out.
    fn is_outside_search(&self, namespace: &str) -> bool {
        let mut dir = self.store.root().to_path_buf();
        for (depth, name) in namespace.split('/').filter(|n| !n.is_empty()).enumerate() {
            dir.push(name);
            if (depth == 0 && matches!(name, "trash" | "internal")) || is_nested_store(&dir) {
                return true;
            }
        }
        false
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
        let is_skipped =
            is_root && mmu_core::default_skip_top_level_dirs().contains(&name.as_str());
        if !is_skipped && mmu_core::is_valid_dir_name(&name) && entry.file_type()?.is_dir() {
            names.push(name);
        }
    }
    Ok(names)
}

/// One line of a listing. A folder has the totals of all records below it.
#[derive(Default)]
struct Row<'a> {
    is_dir: bool,
    name: &'a str,
    summary: &'a str,
    tags: &'a [String],
    revision: u32,
    bytes: u64,
    tokens: u64,
    last_write: &'a str,
}

impl Row<'_> {
    fn answer(&self) -> Value {
        json!({
            "kind": if self.is_dir { "Dir" } else { "Memory" },
            "name": self.name,
            "summary": self.summary,
            "tags": self.tags,
            "revision": self.revision,
            "bytes": self.bytes,
            "tokens": self.tokens,
            "last_write": self.last_write,
        })
    }
}

/// One row for each record in `namespace` and one for each folder.
fn list_children(index: &SearchIndex, namespace: &str, folders: &[String]) -> Value {
    let empty_folder = |name| Row {
        is_dir: true,
        name,
        ..Row::default()
    };
    let mut rows: BTreeMap<&str, Row> = folders
        .iter()
        .map(|name| (name.as_str(), empty_folder(name)))
        .collect();
    let (mut count, mut bytes, mut tokens) = (0u64, 0, 0);
    for meta in index.records().filter(|m| m.is_below(Some(namespace))) {
        count += 1;
        bytes += meta.content_bytes;
        tokens += meta.token_estimate;
        let below = meta.path[namespace.len()..].trim_start_matches('/');
        let Some((folder, _)) = below.split_once('/') else {
            let row = Row {
                is_dir: false,
                name: below,
                summary: &meta.summary,
                tags: &meta.tags,
                revision: meta.revision,
                bytes: meta.content_bytes,
                tokens: meta.token_estimate,
                last_write: &meta.last_write,
            };
            rows.insert(below, row);
            continue;
        };
        let row = rows.entry(folder).or_insert_with(|| empty_folder(folder));
        row.bytes += meta.content_bytes;
        row.tokens += meta.token_estimate;
        row.last_write = row.last_write.max(&meta.last_write);
    }
    let dir_count = rows.values().filter(|row| row.is_dir).count();
    let parent = namespace.rsplit_once('/').map_or("", |(parent, _)| parent);
    let mut answer = json!({
        "namespace": namespace,
        "parent_namespace": (!namespace.is_empty()).then_some(parent),
        "direct_dir_count": dir_count,
        "direct_memory_count": rows.len() - dir_count,
        "recursive_memory_count": count,
        "recursive_bytes": bytes,
        "recursive_tokens": tokens,
    });
    answer["entries"] = rows.values().map(Row::answer).collect();
    answer
}

fn index_answer(index: &IndexFile) -> Value {
    let row = |entry: &IndexEntry| {
        let row = Row {
            is_dir: entry.kind == EntryKind::Dir,
            name: &entry.name,
            summary: &entry.summary,
            tags: &entry.tags,
            revision: entry.revision,
            bytes: entry.content_bytes,
            tokens: entry.token_estimate,
            last_write: &entry.last_write,
        };
        row.answer()
    };
    let mut answer = json!({
        "namespace": index.namespace,
        "parent_namespace": index.parent_namespace,
        "direct_dir_count": index.direct_dir_count,
        "direct_memory_count": index.direct_memory_count,
        "recursive_memory_count": index.recursive_memory_count,
        "recursive_bytes": index.recursive_bytes,
        "recursive_tokens": index.recursive_tokens,
    });
    answer["entries"] = index.entries.iter().map(row).collect();
    answer
}
