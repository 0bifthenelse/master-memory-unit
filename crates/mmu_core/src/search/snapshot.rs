use super::{PathMeta, SearchIndex, SearchSnapshot, SEARCH_INDEX_FILE_NAME};
use crate::persistent::atomic_write_bytes;
use crate::record::MemoryRecord;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

impl SearchSnapshot {
    pub fn new(generation: u64, index: SearchIndex) -> Self {
        Self { generation, index }
    }

    pub fn serialize(&self) -> String {
        let raw = self.index.serialize();
        raw.replacen(
            "TYPE=SEARCH_INDEX\n",
            &format!("TYPE=SEARCH_INDEX\nGENERATION={}\n", self.generation),
            1,
        )
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let generation = raw
            .lines()
            .find_map(|line| line.strip_prefix("GENERATION="))
            .and_then(|value| value.parse().ok())?;
        Some(Self {
            generation,
            index: SearchIndex::parse(raw)?,
        })
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        atomic_write_bytes(dir, SEARCH_INDEX_FILE_NAME, self.serialize().as_bytes())
    }

    pub fn load(dir: &Path) -> io::Result<Self> {
        let raw = std::fs::read_to_string(dir.join(SEARCH_INDEX_FILE_NAME))?;
        Self::parse(&raw)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed search snapshot"))
    }
}

impl SearchIndex {
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        out.push_str("TYPE=SEARCH_INDEX\n");
        out.push_str("PATHS_BEGIN\n");
        for meta in self.paths.values() {
            out.push_str(&format!(
                "{path}\t{namespace}\t{revision:08}\t{bytes}\t{tokens}\t{last_write}\t{hash}\t{kind}\t{status}\t{date}\t{tags}\t{summary}\n",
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
            ));
        }
        out.push_str("PATHS_END\n");
        out.push_str("CONTENT_BEGIN\n");
        for meta in self.paths.values() {
            out.push_str(&format!(
                "{path}\t{bytes}\n{content}\n",
                path = meta.path,
                bytes = meta.content.len(),
                content = meta.content,
            ));
        }
        out.push_str("CONTENT_END\n");
        out
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (_, rest) = raw.split_once("PATHS_BEGIN\n")?;
        let (paths_block, rest) = rest.split_once("PATHS_END\n")?;
        let (_, rest) = rest.split_once("CONTENT_BEGIN\n")?;
        let content_block = rest.strip_suffix("CONTENT_END\n")?;

        let mut metas: BTreeMap<String, PathMeta> = BTreeMap::new();
        for line in paths_block.lines() {
            if line.is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.splitn(12, '\t').collect();
            if fields.len() != 12 {
                return None;
            }
            let optional = |raw: &str| (!raw.is_empty()).then(|| raw.to_string());
            let meta = PathMeta {
                path: fields[0].to_string(),
                namespace: fields[1].to_string(),
                revision: fields[2].parse().ok()?,
                content_bytes: fields[3].parse().ok()?,
                token_estimate: fields[4].parse().ok()?,
                last_write: fields[5].to_string(),
                content_sha256: fields[6].to_string(),
                record_type: fields[7].to_string(),
                status: optional(fields[8]),
                date: optional(fields[9]),
                tags: if fields[10].is_empty() {
                    Vec::new()
                } else {
                    fields[10].split(',').map(|s| s.to_string()).collect()
                },
                summary: fields[11].to_string(),
                content: String::new(),
            };
            metas.insert(meta.path.clone(), meta);
        }

        let mut cursor = content_block;
        while !cursor.is_empty() {
            let (header_line, remainder) = cursor.split_once('\n')?;
            let (path, byte_len_raw) = header_line.split_once('\t')?;
            let byte_len: usize = byte_len_raw.parse().ok()?;
            if remainder.len() < byte_len + 1 {
                return None;
            }
            let content = &remainder[..byte_len];
            cursor = &remainder[byte_len + 1..];
            if let Some(meta) = metas.get_mut(path) {
                meta.content = content.to_string();
            }
        }

        let mut index = SearchIndex::new();
        for meta in metas.into_values() {
            let record = MemoryRecord {
                last_read: None,
                last_write: meta.last_write.clone(),
                revision: meta.revision,
                record_type: meta.record_type.clone(),
                path: meta.path.clone(),
                created: meta.last_write.clone(),
                created_by: String::new(),
                last_read_by: "NONE".to_string(),
                last_write_by: String::new(),
                summary: meta.summary.clone(),
                tags: meta.tags.clone(),
                content_sha256: meta.content_sha256.clone(),
                content_bytes: meta.content_bytes,
                token_estimate: meta.token_estimate,
                status: meta.status.clone(),
                date: meta.date.clone(),
                content: meta.content,
            };
            index.index_record(&meta.path, &record);
        }
        Some(index)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        atomic_write_bytes(dir, SEARCH_INDEX_FILE_NAME, self.serialize().as_bytes())
    }

    pub fn load(dir: &Path) -> io::Result<Self> {
        let raw = std::fs::read_to_string(dir.join(SEARCH_INDEX_FILE_NAME))?;
        Self::parse(&raw)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed search index"))
    }
}
