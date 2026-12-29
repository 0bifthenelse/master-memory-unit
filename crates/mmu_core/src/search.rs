#[cfg(test)]
use std::sync::Mutex;

#[cfg(test)]
static CANONICAL_TREE_WALKS: Mutex<BTreeMap<std::path::PathBuf, usize>> =
    Mutex::new(BTreeMap::new());

#[cfg(test)]
pub fn register_canonical_tree_walk_root(root: &std::path::Path) {
    CANONICAL_TREE_WALKS
        .lock()
        .expect("tree walk counter poisoned")
        .insert(root.to_path_buf(), 0);
}

#[cfg(test)]
pub fn unregister_canonical_tree_walk_root(root: &std::path::Path) {
    CANONICAL_TREE_WALKS
        .lock()
        .expect("tree walk counter poisoned")
        .remove(root);
}

#[cfg(test)]
pub fn canonical_tree_walk_count(root: &std::path::Path) -> usize {
    CANONICAL_TREE_WALKS
        .lock()
        .expect("tree walk counter poisoned")
        .get(root)
        .copied()
        .unwrap_or(0)
}

use crate::persistent::{atomic_write_bytes, MemoryStore, StoreError};
use crate::record::MemoryRecord;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

pub const SEARCH_INDEX_FILE_NAME: &str = "SEARCH_INDEX";
const SNIPPET_RADIUS: usize = 160;
const PATH_BOOST: u32 = 5;
const SUMMARY_BOOST: u32 = 3;
const TAG_BOOST: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posting {
    pub path: String,
    pub positions: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathMeta {
    pub path: String,
    pub namespace: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub revision: u32,
    pub last_write: String,
    pub content_bytes: u64,
    pub token_estimate: u64,
    pub content_sha256: String,
    pub record_type: String,
    pub status: Option<String>,
    pub date: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchIndex {
    pub tokens: BTreeMap<String, Vec<Posting>>,
    /// token -> path -> weight from path components, summary and tags.
    pub boosts: BTreeMap<String, BTreeMap<String, u32>>,
    pub paths: BTreeMap<String, PathMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub path: String,
    pub score: u32,
    pub summary: String,
    pub tags: Vec<String>,
    pub revision: u32,
    pub snippet: String,
    pub record_type: String,
    pub status: Option<String>,
    pub date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    pub next_cursor: Option<usize>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSnapshot {
    pub generation: u64,
    pub index: SearchIndex,
}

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

pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn namespace_of(rel_path: &str) -> String {
    match rel_path.rsplit_once('/') {
        Some((ns, _)) => ns.to_string(),
        None => String::new(),
    }
}

impl SearchIndex {
    pub fn new() -> Self {
        SearchIndex::default()
    }

    fn index_record(&mut self, rel_path: &str, record: &MemoryRecord) {
        let tokens = tokenize(&record.content);
        for (position, token) in tokens.iter().enumerate() {
            let postings = self.tokens.entry(token.clone()).or_default();
            match postings.iter_mut().find(|p| p.path == rel_path) {
                Some(posting) => posting.positions.push(position as u32),
                None => postings.push(Posting {
                    path: rel_path.to_string(),
                    positions: vec![position as u32],
                }),
            }
        }
        let mut weighted: Vec<(String, u32)> = tokenize(rel_path)
            .into_iter()
            .map(|token| (token, PATH_BOOST))
            .collect();
        weighted.extend(
            tokenize(&record.summary)
                .into_iter()
                .map(|token| (token, SUMMARY_BOOST)),
        );
        for tag in &record.tags {
            weighted.extend(tokenize(tag).into_iter().map(|token| (token, TAG_BOOST)));
        }
        for (token, weight) in weighted {
            *self
                .boosts
                .entry(token)
                .or_default()
                .entry(rel_path.to_string())
                .or_insert(0) += weight;
        }
        self.paths.insert(
            rel_path.to_string(),
            PathMeta {
                path: rel_path.to_string(),
                namespace: namespace_of(rel_path),
                summary: record.summary.clone(),
                tags: record.tags.clone(),
                revision: record.revision,
                last_write: record.last_write.clone(),
                content_bytes: record.content_bytes,
                token_estimate: record.token_estimate,
                content_sha256: record.content_sha256.clone(),
                record_type: record.record_type.clone(),
                status: record.status.clone(),
                date: record.date.clone(),
                content: record.content.clone(),
            },
        );
    }

    /// Removes every trace of `path` from the index.
    pub fn remove_path(&mut self, path: &str) {
        if self.paths.remove(path).is_none() {
            return;
        }
        self.tokens.retain(|_, postings| {
            postings.retain(|posting| posting.path != path);
            !postings.is_empty()
        });
        self.boosts.retain(|_, weights| {
            weights.remove(path);
            !weights.is_empty()
        });
    }

    /// Replaces the indexed state of one record.
    pub fn upsert_record(&mut self, rel: &str, record: &MemoryRecord) {
        self.remove_path(rel);
        self.index_record(rel, record);
    }

    /// Rebuilds the entire index from canonical records under `store`,
    /// skipping the given top-level internal directory names.
    pub fn build_from_store(
        store: &MemoryStore,
        skip_top_level: &[&str],
    ) -> Result<Self, StoreError> {
        let mut index = SearchIndex::new();
        let root = store.root().to_path_buf();
        walk_records(&root, &root, skip_top_level, true, &mut index)?;
        Ok(index)
    }

    /// Rebuilds the entire search index using a PathPolicy for exclusion
    /// decisions. This is the preferred method for new code.
    pub fn build_from_store_with_policy(
        store: &MemoryStore,
        policy: &crate::path_policy::PathPolicy,
    ) -> Result<Self, StoreError> {
        let mut index = SearchIndex::new();
        #[cfg(test)]
        if let Some(count) = CANONICAL_TREE_WALKS
            .lock()
            .expect("tree walk counter poisoned")
            .get_mut(store.root())
        {
            *count += 1;
        }
        let root = store.root().to_path_buf();
        walk_records_with_policy(&root, &root, policy, true, &mut index)?;
        Ok(index)
    }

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

    pub fn exact_path(&self, path: &str) -> Option<&PathMeta> {
        self.paths.get(path)
    }

    pub fn prefix(&self, prefix: &str, max_results: usize) -> Vec<&PathMeta> {
        self.paths
            .range(prefix.to_string()..)
            .take_while(|(k, _)| k.starts_with(prefix))
            .map(|(_, v)| v)
            .take(max_results)
            .collect()
    }

    pub fn namespace(&self, namespace: &str, max_results: usize) -> Vec<&PathMeta> {
        self.paths
            .values()
            .filter(|m| m.namespace == namespace)
            .take(max_results)
            .collect()
    }

    fn make_snippet(content: &str, position_hint: Option<usize>) -> String {
        if content.is_empty() {
            return String::new();
        }
        let center = position_hint.unwrap_or(0).min(content.len());
        let start = center.saturating_sub(SNIPPET_RADIUS);
        let end = (center + SNIPPET_RADIUS).min(content.len());
        let mut start = start;
        while start > 0 && !content.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = end;
        while end < content.len() && !content.is_char_boundary(end) {
            end += 1;
        }
        content[start..end].to_string()
    }

    pub fn search_ranked(
        &self,
        query: &str,
        tag_filter: Option<&str>,
        namespace_filter: Option<&str>,
        max_results: usize,
        cursor: usize,
    ) -> SearchResults {
        let mut query_tokens = tokenize(query);
        query_tokens.sort();
        query_tokens.dedup();
        // path -> (distinct matched tokens, score, matched tokens)
        let mut scores: BTreeMap<&str, (usize, u32, Vec<&str>)> = BTreeMap::new();

        for token in &query_tokens {
            let mut matched: BTreeMap<&str, u32> = BTreeMap::new();
            if let Some(postings) = self.tokens.get(token) {
                for posting in postings {
                    *matched.entry(posting.path.as_str()).or_insert(0) +=
                        posting.positions.len() as u32;
                }
            }
            if let Some(weights) = self.boosts.get(token) {
                for (path, weight) in weights {
                    *matched.entry(path.as_str()).or_insert(0) += weight;
                }
            }
            for (path, score) in matched {
                let entry = scores.entry(path).or_insert((0, 0, Vec::new()));
                entry.0 += 1;
                entry.1 += score;
                entry.2.push(token.as_str());
            }
        }

        let tag_filter = tag_filter.map(str::to_lowercase);
        let namespace_filter = namespace_filter.filter(|ns| !ns.is_empty());
        let mut ranked: Vec<(&str, usize, u32, Vec<&str>)> = scores
            .into_iter()
            .filter(|(path, _)| {
                let Some(meta) = self.paths.get(*path) else {
                    return false;
                };
                let tag_ok = tag_filter
                    .as_deref()
                    .is_none_or(|tag| meta.tags.iter().any(|t| t.to_lowercase() == tag));
                let ns_ok = namespace_filter.is_none_or(|ns| {
                    meta.namespace == ns
                        || meta
                            .namespace
                            .strip_prefix(ns)
                            .is_some_and(|rest| rest.starts_with('/'))
                });
                tag_ok && ns_ok
            })
            .map(|(path, (distinct, score, tokens))| (path, distinct, score, tokens))
            .collect();

        ranked.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(b.0))
        });

        let total = ranked.len();
        let page: Vec<_> = ranked.into_iter().skip(cursor).take(max_results).collect();
        let next_cursor = if cursor + page.len() < total {
            Some(cursor + page.len())
        } else {
            None
        };

        let hits = page
            .into_iter()
            .filter_map(|(path, _, score, tokens)| {
                let meta = self.paths.get(path)?;
                let lowered = meta.content.to_ascii_lowercase();
                let offset = tokens
                    .iter()
                    .filter_map(|token| lowered.find(token))
                    .min()
                    .unwrap_or(0);
                Some(SearchHit {
                    path: path.to_string(),
                    score,
                    summary: meta.summary.clone(),
                    tags: meta.tags.clone(),
                    revision: meta.revision,
                    snippet: Self::make_snippet(&meta.content, Some(offset)),
                    record_type: meta.record_type.clone(),
                    status: meta.status.clone(),
                    date: meta.date.clone(),
                })
            })
            .collect();

        SearchResults {
            hits,
            next_cursor,
            truncated: next_cursor.is_some(),
        }
    }

    pub fn search_phrase(&self, phrase: &str, max_results: usize) -> SearchResults {
        let phrase_tokens = tokenize(phrase);
        if phrase_tokens.is_empty() {
            return SearchResults::default();
        }

        let mut hits = Vec::new();
        for (path, meta) in &self.paths {
            let content_tokens = tokenize(&meta.content);
            let found = content_tokens
                .windows(phrase_tokens.len())
                .position(|w| w == phrase_tokens.as_slice());
            if let Some(_start_token_idx) = found {
                let char_pos = meta.content.to_lowercase().find(&phrase.to_lowercase());
                hits.push(SearchHit {
                    path: path.clone(),
                    score: 1,
                    summary: meta.summary.clone(),
                    tags: meta.tags.clone(),
                    revision: meta.revision,
                    snippet: Self::make_snippet(&meta.content, char_pos),
                    record_type: meta.record_type.clone(),
                    status: meta.status.clone(),
                    date: meta.date.clone(),
                });
                if hits.len() >= max_results {
                    break;
                }
            }
        }

        SearchResults {
            hits,
            next_cursor: None,
            truncated: false,
        }
    }
}

fn walk_records(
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
fn walk_records_with_policy(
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_search_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    fn seed(store: &MemoryStore, rel: &str, tags: &[&str], content: &str) {
        let record = MemoryRecord::new(
            rel.to_string(),
            "agent:pi".to_string(),
            format!("SUMMARY FOR {}", rel.to_uppercase()),
            tags.iter().map(|t| t.to_string()).collect(),
            content.to_string(),
        );
        store.write_record_atomic(Path::new(rel), &record).unwrap();
    }

    #[test]
    fn builds_and_ranks_by_token_frequency() {
        let (store, dir) = temp_store();
        seed(
            &store,
            "blockchain/security/audit/REENTRANCY",
            &["security"],
            "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE REENTRANCY REENTRANCY",
        );
        seed(
            &store,
            "blockchain/security/audit/ACCESS_CONTROL",
            &["security"],
            "MISSING ONLYOWNER MODIFIER ALLOWS UNAUTHORIZED ACCESS",
        );

        let index = SearchIndex::build_from_store(&store, &["internal", "trash"]).unwrap();
        let results = index.search_ranked("reentrancy", None, None, 10, 0);
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].path, "blockchain/security/audit/REENTRANCY");
        assert!(results.hits[0].score >= 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tag_filter_narrows_results() {
        let (store, dir) = temp_store();
        seed(&store, "a/ONE", &["alpha"], "SHARED TOKEN APPEARS HERE");
        seed(&store, "a/TWO", &["beta"], "SHARED TOKEN APPEARS HERE TOO");

        let index = SearchIndex::build_from_store(&store, &[]).unwrap();
        let results = index.search_ranked("shared", Some("Alpha"), None, 10, 0);
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].path, "a/ONE");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn phrase_search_requires_adjacent_tokens() {
        let (store, dir) = temp_store();
        seed(&store, "a/ONE", &[], "THE QUICK BROWN FOX JUMPS");
        seed(&store, "a/TWO", &[], "QUICK AND THEN LATER BROWN FOX");

        let index = SearchIndex::build_from_store(&store, &[]).unwrap();
        let results = index.search_phrase("brown fox", 10);
        assert_eq!(results.hits.len(), 2);

        let results = index.search_phrase("quick brown", 10);
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].path, "a/ONE");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prefix_and_exact_and_namespace_lookups() {
        let (store, dir) = temp_store();
        seed(&store, "blockchain/security/audit/REENTRANCY", &[], "X");
        seed(&store, "blockchain/security/audit/ACCESS_CONTROL", &[], "Y");
        seed(&store, "blockchain/perf/GAS", &[], "Z");

        let index = SearchIndex::build_from_store(&store, &[]).unwrap();

        assert!(index
            .exact_path("blockchain/security/audit/REENTRANCY")
            .is_some());
        assert!(index.exact_path("nonexistent/PATH").is_none());

        let prefixed = index.prefix("blockchain/security/audit/", 10);
        assert_eq!(prefixed.len(), 2);

        let ns = index.namespace("blockchain/perf", 10);
        assert_eq!(ns.len(), 1);
        assert_eq!(ns[0].path, "blockchain/perf/GAS");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pagination_bounds_results_and_returns_cursor() {
        let (store, dir) = temp_store();
        for i in 0..5 {
            seed(&store, &format!("a/RECORD_{i}"), &[], "COMMON TOKEN NEEDLE");
        }
        let index = SearchIndex::build_from_store(&store, &[]).unwrap();
        let page1 = index.search_ranked("needle", None, None, 2, 0);
        assert_eq!(page1.hits.len(), 2);
        assert!(page1.next_cursor.is_some());

        let page2 = index.search_ranked("needle", None, None, 2, page1.next_cursor.unwrap());
        assert_eq!(page2.hits.len(), 2);
        assert!(page2.next_cursor.is_some());

        let page3 = index.search_ranked("needle", None, None, 2, page2.next_cursor.unwrap());
        assert_eq!(page3.hits.len(), 1);
        assert!(page3.next_cursor.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn serialize_and_load_round_trip_preserves_search_behavior() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &["tag1"], "SEARCHABLE BODY TEXT");
        let index = SearchIndex::build_from_store(&store, &[]).unwrap();

        let internal_dir = dir.join("internal_search_test");
        std::fs::create_dir_all(&internal_dir).unwrap();
        index.save(&internal_dir).unwrap();
        let loaded = SearchIndex::load(&internal_dir).unwrap();

        let results = loaded.search_ranked("searchable", None, None, 10, 0);
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].path, "a/RECORD");
        std::fs::remove_dir_all(&dir).ok();
    }
    #[test]
    fn snapshot_round_trip_preserves_exact_generation() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &["tag"], "SEARCHABLE BODY");
        let index = SearchIndex::build_from_store(&store, &[]).unwrap();
        let snapshot = SearchSnapshot::new(42, index);
        let snapshot_dir = dir.join("snapshot");
        std::fs::create_dir_all(&snapshot_dir).unwrap();
        snapshot.save(&snapshot_dir).unwrap();
        let loaded = SearchSnapshot::load(&snapshot_dir).unwrap();
        assert_eq!(loaded.generation, 42);
        assert_eq!(loaded.index, snapshot.index);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn malformed_and_old_snapshots_are_cache_misses() {
        assert!(SearchSnapshot::parse("TYPE=SEARCH_INDEX\n").is_none());
        assert!(SearchSnapshot::parse("TYPE=SEARCH_INDEX\nGENERATION=nope\n").is_none());
        assert!(SearchSnapshot::parse("TYPE=OLD_INDEX\nGENERATION=7\n").is_none());
        let old_nine_field = "TYPE=SEARCH_INDEX\nGENERATION=3\nPATHS_BEGIN\na/R\ta\t00000001\t1\t1\tT\tH\t\tS\nPATHS_END\nCONTENT_BEGIN\nCONTENT_END\n";
        assert!(SearchSnapshot::parse(old_nine_field).is_none());
    }

    #[test]
    fn path_names_match_and_namespace_filter_scopes() {
        let (store, dir) = temp_store();
        seed(
            &store,
            "project/equilibrium/ROUTE_NOTE",
            &[],
            "Flash cursor fix",
        );
        seed(
            &store,
            "project/other/NOTE",
            &[],
            "equilibrium mentioned once",
        );
        let mut index = SearchIndex::build_from_store(&store, &[]).unwrap();
        let results = index.search_ranked("equilibrium", None, None, 10, 0);
        assert_eq!(results.hits[0].path, "project/equilibrium/ROUTE_NOTE");
        assert_eq!(results.hits.len(), 2);
        let scoped = index.search_ranked("equilibrium", None, Some("project/equilibrium"), 10, 0);
        assert_eq!(scoped.hits.len(), 1);
        let none = index.search_ranked("equilibrium", None, Some("project/equi"), 10, 0);
        assert!(none.hits.is_empty());

        let long = format!("{} needle tail", "x ".repeat(300));
        seed(&store, "a/LONG", &[], &long);
        let record = store.read_record(Path::new("a/LONG")).unwrap();
        index.upsert_record("a/LONG", &record);
        let hit = &index.search_ranked("needle", None, None, 1, 0).hits[0];
        assert!(hit.snippet.contains("needle"), "{}", hit.snippet);

        index.remove_path("a/LONG");
        assert!(index
            .search_ranked("needle", None, None, 10, 0)
            .hits
            .is_empty());
        assert!(!index.tokens.contains_key("needle"));
        assert!(index.boosts.values().all(|w| !w.contains_key("a/LONG")));
        std::fs::remove_dir_all(&dir).ok();
    }
}
