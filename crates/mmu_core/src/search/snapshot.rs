//! The index on disk: one text file that all processes share. Its format never changes without a migration.
use super::{PathMeta, SearchIndex, SEARCH_INDEX_FILE_NAME};
use crate::persistent::atomic_write_derived;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

fn header(generation: u64) -> String {
    format!("TYPE=SEARCH_INDEX\nGENERATION={generation}\n")
}

/// Not synced: `load_snapshot` refuses a damaged file, and the records can build it again.
pub(super) fn save_snapshot(dir: &Path, generation: u64, index: &SearchIndex) -> io::Result<()> {
    let bytes = serialize(generation, index);
    atomic_write_derived(dir, SEARCH_INDEX_FILE_NAME, bytes.as_bytes())
}

/// The saved index and its generation, unless it is newer than `up_to`.
pub(super) fn load_snapshot(dir: &Path, up_to: u64) -> Option<(u64, SearchIndex)> {
    let mut reader = BufReader::new(File::open(dir.join(SEARCH_INDEX_FILE_NAME)).ok()?);
    let mut raw = String::new();
    reader.read_line(&mut raw).ok()?;
    reader.read_line(&mut raw).ok()?;
    let generation = raw
        .strip_prefix("TYPE=SEARCH_INDEX\nGENERATION=")?
        .strip_suffix('\n')?
        .parse()
        .ok()?;
    if generation > up_to {
        return None;
    }
    raw.clear();
    reader.read_to_string(&mut raw).ok()?;
    Some((generation, parse_body(&raw)?))
}

fn serialize(generation: u64, index: &SearchIndex) -> String {
    let mut out = header(generation);
    out.push_str("PATHS_BEGIN\n");
    for meta in index.records() {
        let _ = writeln!(
            out,
            "{path}\t{namespace}\t{revision:08}\t{bytes}\t{tokens}\t{last_write}\t{hash}\t{kind}\t{status}\t{date}\t{tags}\t{summary}",
            path = meta.path,
            namespace = meta.namespace,
            revision = meta.revision,
            bytes = meta.content_bytes,
            tokens = meta.token_estimate,
            last_write = meta.last_write,
            hash = meta.content_sha256,
            kind = meta.record_type,
            status = meta.status.as_deref().unwrap_or_default(),
            date = meta.date.as_deref().unwrap_or_default(),
            tags = meta.tags.join(","),
            summary = meta.summary,
        );
    }
    out.push_str("PATHS_END\nCONTENT_BEGIN\n");
    for meta in index.records() {
        let _ = writeln!(
            out,
            "{path}\t{bytes}\n{content}",
            path = meta.path,
            bytes = meta.content.len(),
            content = meta.content,
        );
    }
    out.push_str("CONTENT_END\n");
    out
}

/// Everything after the header.
fn parse_body(raw: &str) -> Option<SearchIndex> {
    let rest = raw.strip_prefix("PATHS_BEGIN\n")?;
    let (paths_block, rest) = rest.split_once("PATHS_END\nCONTENT_BEGIN\n")?;
    let mut contents = rest.strip_suffix("CONTENT_END\n")?;

    let mut metas: BTreeMap<&str, PathMeta> = BTreeMap::new();
    for line in paths_block.lines() {
        let fields: Vec<&str> = line.splitn(12, '\t').collect();
        let [path, namespace, revision, bytes, tokens, last_write, hash, kind, status, date, tags, summary] =
            fields[..]
        else {
            return None;
        };
        let optional = |field: &str| (!field.is_empty()).then(|| field.to_string());
        let meta = PathMeta {
            path: path.to_string(),
            namespace: namespace.to_string(),
            revision: revision.parse().ok()?,
            content_bytes: bytes.parse().ok()?,
            token_estimate: tokens.parse().ok()?,
            last_write: last_write.to_string(),
            content_sha256: hash.to_string(),
            record_type: kind.to_string(),
            status: optional(status),
            date: optional(date),
            tags: if tags.is_empty() {
                Vec::new()
            } else {
                tags.split(',').map(str::to_string).collect()
            },
            summary: summary.to_string(),
            content: String::new(),
        };
        metas.insert(path, meta);
    }

    while !contents.is_empty() {
        let (line, rest) = contents.split_once('\n')?;
        let (path, len) = line.split_once('\t')?;
        let len: usize = len.parse().ok()?;
        let content = rest.get(..len)?;
        contents = rest[len..].strip_prefix('\n')?;
        if let Some(meta) = metas.get_mut(path) {
            meta.content = content.to_string();
        }
    }

    let mut index = SearchIndex::default();
    metas.into_values().for_each(|meta| index.insert(meta));
    index.shrink();
    Some(index)
}
