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

mod snapshot;
#[cfg(test)]
mod tests;
mod walk;

use self::walk::{walk_records, walk_records_with_policy};
use crate::persistent::{MemoryStore, StoreError};
use crate::record::MemoryRecord;
use std::collections::BTreeMap;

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
