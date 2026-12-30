pub mod cache;
mod snapshot;
#[cfg(test)]
mod tests;
mod walk;

use crate::path_policy::PathPolicy;
use crate::persistent::{MemoryStore, StoreError};
use crate::record::MemoryRecord;
use std::collections::BTreeMap;

pub const SEARCH_INDEX_FILE_NAME: &str = "SEARCH_INDEX";
const SNIPPET_RADIUS: usize = 160;
const PATH_BOOST: u32 = 5;
const SUMMARY_BOOST: u32 = 3;
const TAG_BOOST: u32 = 3;

/// Weight of one term in one record: occurrences in the text plus path, summary and tag boosts.
#[derive(Debug)]
struct Posting {
    record: u32,
    weight: u32,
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

impl PathMeta {
    pub fn from_record(path: &str, record: &MemoryRecord) -> Self {
        PathMeta {
            path: path.to_string(),
            namespace: namespace_of(path),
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
        }
    }

    /// True for a record in `namespace` or in a folder below it. No namespace means all records.
    pub fn is_below(&self, namespace: Option<&str>) -> bool {
        namespace.is_none_or(|ns| {
            ns.is_empty()
                || self
                    .namespace
                    .strip_prefix(ns)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    /// Each distinct term of the record with its weight, sorted.
    fn weighted_terms(&self) -> Vec<(String, u32)> {
        let boosted = |text: &str, weight| tokenize(text).into_iter().map(move |t| (t, weight));
        let mut terms: Vec<(String, u32)> = boosted(&self.content, 1)
            .chain(boosted(&self.path, PATH_BOOST))
            .chain(boosted(&self.summary, SUMMARY_BOOST))
            .collect();
        for tag in &self.tags {
            terms.extend(boosted(tag, TAG_BOOST));
        }
        terms.sort_unstable();
        terms.dedup_by(|next, kept| {
            let same = next.0 == kept.0;
            if same {
                kept.1 += next.1;
            }
            same
        });
        terms
    }
}

#[derive(Debug, Default)]
pub struct SearchIndex {
    terms: BTreeMap<Box<str>, Vec<Posting>>,
    /// The slot number is `Posting::record`. A freed slot is used again.
    records: Vec<Option<PathMeta>>,
    ids: BTreeMap<String, u32>,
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
    /// Adds one record, or replaces the state of the record with the same path.
    pub fn insert(&mut self, meta: PathMeta) {
        self.remove_path(&meta.path);
        // Slots are free only after a removal, so a bulk load never searches for one.
        let slot = if self.ids.len() < self.records.len() {
            self.records.iter().position(Option::is_none)
        } else {
            None
        };
        let slot = slot.unwrap_or_else(|| {
            self.records.push(None);
            self.records.len() - 1
        });
        let record = slot as u32;
        for (term, weight) in meta.weighted_terms() {
            self.terms
                .entry(term.into_boxed_str())
                .or_default()
                .push(Posting { record, weight });
        }
        self.ids.insert(meta.path.clone(), record);
        self.records[slot] = Some(meta);
    }

    /// Removes every trace of `path` from the index.
    pub fn remove_path(&mut self, path: &str) {
        let Some(record) = self.ids.remove(path) else {
            return;
        };
        let Some(meta) = self.records[record as usize].take() else {
            return;
        };
        for (term, _) in meta.weighted_terms() {
            let Some(postings) = self.terms.get_mut(term.as_str()) else {
                continue;
            };
            postings.retain(|posting| posting.record != record);
            if postings.is_empty() {
                self.terms.remove(term.as_str());
            }
        }
    }

    /// Builds the index from the records under `store`. `policy` names the folders to skip.
    pub fn build_from_store_with_policy(
        store: &MemoryStore,
        policy: &PathPolicy,
    ) -> Result<Self, StoreError> {
        let mut index = SearchIndex::default();
        walk::walk_records(store.root(), store.root(), policy, true, &mut index)?;
        index.shrink();
        Ok(index)
    }

    /// Returns the spare capacity that a bulk load leaves in each list.
    fn shrink(&mut self) {
        self.terms.values_mut().for_each(Vec::shrink_to_fit);
        self.records.shrink_to_fit();
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// All records in path order.
    pub fn records(&self) -> impl Iterator<Item = &PathMeta> {
        self.ids
            .values()
            .filter_map(|record| self.records[*record as usize].as_ref())
    }

    pub fn exact_path(&self, path: &str) -> Option<&PathMeta> {
        self.records[*self.ids.get(path)? as usize].as_ref()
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
        // record -> (score, matched tokens)
        let mut scores: BTreeMap<u32, (u32, Vec<&str>)> = BTreeMap::new();
        for token in &query_tokens {
            for posting in self.terms.get(token.as_str()).into_iter().flatten() {
                let (score, tokens) = scores.entry(posting.record).or_default();
                *score += posting.weight;
                tokens.push(token);
            }
        }

        let tag_filter = tag_filter.map(str::to_lowercase);
        let mut ranked: Vec<(&PathMeta, u32, Vec<&str>)> = scores
            .into_iter()
            .filter_map(|(record, (score, tokens))| {
                let meta = self.records[record as usize].as_ref()?;
                let tag_ok = tag_filter
                    .as_deref()
                    .is_none_or(|tag| meta.tags.iter().any(|t| t.to_lowercase() == tag));
                (tag_ok && meta.is_below(namespace_filter)).then_some((meta, score, tokens))
            })
            .collect();

        // Most distinct tokens first, then the score, then the path.
        ranked.sort_by(|a, b| {
            (b.2.len(), b.1)
                .cmp(&(a.2.len(), a.1))
                .then_with(|| a.0.path.cmp(&b.0.path))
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
            .map(|(meta, score, tokens)| {
                let lowered = meta.content.to_ascii_lowercase();
                let offset = tokens
                    .iter()
                    .filter_map(|token| lowered.find(token))
                    .min()
                    .unwrap_or(0);
                SearchHit {
                    path: meta.path.clone(),
                    score,
                    summary: meta.summary.clone(),
                    tags: meta.tags.clone(),
                    revision: meta.revision,
                    snippet: Self::make_snippet(&meta.content, Some(offset)),
                    record_type: meta.record_type.clone(),
                    status: meta.status.clone(),
                    date: meta.date.clone(),
                }
            })
            .collect();

        SearchResults {
            hits,
            next_cursor,
            truncated: next_cursor.is_some(),
        }
    }
}
