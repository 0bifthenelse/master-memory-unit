//! Search index over all records: ranking, word forms, and the lines that match a query.
pub mod cache;
mod excerpt;
pub mod likeness;
mod query;
mod snapshot;
mod synonyms;
mod terms;
#[cfg(test)]
mod tests;
mod typos;
pub(crate) mod walk;

pub use excerpt::matching_lines;
pub use synonyms::SYNONYM_FOLDER;
pub use terms::{for_each_term, unique_terms};

use crate::path_policy::{PathClassification, PathPolicy};
use crate::persistent::{MemoryStore, StoreError};
use crate::record::MemoryRecord;
use query::{parse_query, Finder};
use std::collections::BTreeMap;

pub const SEARCH_INDEX_FILE_NAME: &str = "SEARCH_INDEX";
const PATH_BOOST: u32 = 5;
const SUMMARY_BOOST: u32 = 3;
const TAG_BOOST: u32 = 3;
/// BM25: how fast more occurrences of one word stop to count. Low, because records are short.
const K1: f32 = 0.8;
/// BM25: how much a long record loses. Half, because records have 500 tokens at most.
const B: f32 = 0.5;
/// A word beginning is a weaker sign than the full word.
const PREFIX_WEIGHT: f32 = 0.5;
/// Shorter beginnings match unrelated words, such as `cat` and `category`.
const MIN_PREFIX_BYTES: usize = 4;
/// Limits the work for a beginning that many words share.
const MAX_PREFIX_WORDS: usize = 20;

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

    /// Calls `visit` with each word of the record and its weight. A repeated word comes more than once.
    fn for_each_weighted_term(&self, visit: &mut impl FnMut(&str, u32)) {
        for_each_term(&self.content, |term, _| visit(term, 1));
        for_each_term(&self.path, |term, _| visit(term, PATH_BOOST));
        for_each_term(&self.summary, |term, _| visit(term, SUMMARY_BOOST));
        for tag in &self.tags {
            for_each_term(tag, |term, _| visit(term, TAG_BOOST));
        }
    }
}

#[derive(Debug, Default)]
pub struct SearchIndex {
    terms: BTreeMap<Box<str>, Vec<Posting>>,
    /// The slot number is `Posting::record`. A freed slot is used again.
    records: Vec<Option<PathMeta>>,
    /// For each slot of `records`, the sum of the weights of its words.
    lengths: Vec<u32>,
    total_length: u64,
    ids: BTreeMap<String, u32>,
}

/// One word of a query, as the words of the index that match it. A rare word weighs more.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryTerm {
    words: Vec<String>,
    weight: f32,
}

impl QueryTerm {
    /// `word` comes from `for_each_term`.
    fn matches(&self, word: &str) -> bool {
        self.words.iter().any(|own| own == word)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit<'a> {
    pub meta: &'a PathMeta,
    pub score: f32,
}

/// One page of hits. `terms` are the query words for `matching_lines`.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchResults<'a> {
    pub hits: Vec<SearchHit<'a>>,
    pub next_cursor: Option<usize>,
    pub terms: Vec<QueryTerm>,
    /// `typed -> found` for each word that replaces a typing error.
    pub corrected: Vec<String>,
}

/// What a query found in one record.
#[derive(Clone, Default)]
struct Match {
    parts: u32,
    quoted_parts: u32,
    score: f32,
}

fn add_weight(terms: &mut BTreeMap<Box<str>, Vec<Posting>>, term: &str, record: u32, weight: u32) {
    let Some(postings) = terms.get_mut(term) else {
        terms.insert(term.into(), vec![Posting { record, weight }]);
        return;
    };
    // All words of one record are added in a row, so its posting is the last one.
    match postings.last_mut() {
        Some(last) if last.record == record => last.weight += weight,
        _ => postings.push(Posting { record, weight }),
    }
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
            self.lengths.push(0);
            self.records.len() - 1
        });
        let record = slot as u32;
        let mut length = 0;
        meta.for_each_weighted_term(&mut |term, weight| {
            add_weight(&mut self.terms, term, record, weight);
            length += weight;
        });
        self.lengths[slot] = length;
        self.total_length += u64::from(length);
        self.ids.insert(meta.path.clone(), record);
        self.records[slot] = Some(meta);
    }

    /// Removes every trace of `path` from the index.
    pub fn remove_path(&mut self, path: &str) {
        let Some(record) = self.ids.remove(path) else {
            return;
        };
        let slot = record as usize;
        let Some(meta) = self.records[slot].take() else {
            return;
        };
        self.total_length -= u64::from(std::mem::take(&mut self.lengths[slot]));
        meta.for_each_weighted_term(&mut |term, _| {
            let Some(postings) = self.terms.get_mut(term) else {
                return;
            };
            if let Some(at) = postings.iter().position(|p| p.record == record) {
                postings.swap_remove(at);
            }
            if postings.is_empty() {
                self.terms.remove(term);
            }
        });
    }

    /// Builds the index from the records under `store`. `policy` names the folders to skip.
    pub fn build_from_store_with_policy(
        store: &MemoryStore,
        policy: &PathPolicy,
    ) -> Result<Self, StoreError> {
        let files = walk::find_files(store, "", |folder| {
            let full = store.canonical_root().join(folder);
            policy.classify_canonical(&full) == PathClassification::MemoryData
        })?;
        let mut index = SearchIndex::default();
        for meta in walk::read_metas(&files, true) {
            index.insert(meta);
        }
        index.shrink();
        Ok(index)
    }

    /// Returns the spare capacity that a bulk load leaves in each list.
    fn shrink(&mut self) {
        self.terms.values_mut().for_each(Vec::shrink_to_fit);
        self.records.shrink_to_fit();
        self.lengths.shrink_to_fit();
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

    /// Ranks records with BM25: most distinct query parts first, then the score, then the path. A record
    /// without a quoted part is no hit.
    pub fn search_ranked(
        &self,
        query: &str,
        tag_filter: Option<&str>,
        namespace_filter: Option<&str>,
        max_results: usize,
        cursor: usize,
    ) -> SearchResults<'_> {
        let record_count = self.len() as f32;
        let average_length = self.total_length as f32 / record_count.max(1.0);
        let mut terms = Vec::new();
        let mut corrected = Vec::new();
        let parts = parse_query(query);
        let quoted_count = parts.iter().filter(|part| part.is_quoted).count() as u32;
        let finder = Finder::new(self, query, namespace_filter);
        let mut matches = vec![Match::default(); self.records.len()];
        for part in &parts {
            let found = finder.find(part);
            if found.records.is_empty() {
                continue;
            }
            let weight = self.word_weight(found.records.len());
            for (record, count) in found.records {
                let length = self.lengths[record as usize] as f32;
                let norm = K1 * (1.0 - B + B * length / average_length);
                let entry = &mut matches[record as usize];
                entry.parts += 1;
                entry.quoted_parts += u32::from(part.is_quoted);
                entry.score += weight * count * (K1 + 1.0) / (count + norm);
            }
            if part.is_quoted {
                // One term for each word, so the line with the whole phrase wins.
                let weight = weight / found.words.len() as f32;
                terms.extend(found.words.into_iter().map(|word| QueryTerm {
                    words: vec![word],
                    weight,
                }));
            } else {
                terms.push(QueryTerm {
                    words: found.words,
                    weight,
                });
            }
            corrected.extend(found.corrected);
        }

        let tag_filter = tag_filter.map(str::to_lowercase);
        let mut ranked: Vec<(&PathMeta, u32, f32)> = matches
            .into_iter()
            .zip(&self.records)
            .filter(|(found, _)| found.parts > 0 && found.quoted_parts == quoted_count)
            .filter_map(|(found, meta)| {
                let meta = meta.as_ref()?;
                let tag_ok = tag_filter
                    .as_deref()
                    .is_none_or(|tag| meta.tags.iter().any(|t| t.to_lowercase() == tag));
                (tag_ok && meta.is_below(namespace_filter)).then_some((
                    meta,
                    found.parts,
                    found.score,
                ))
            })
            .collect();
        ranked.sort_unstable_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| a.0.path.cmp(&b.0.path))
        });

        let total = ranked.len();
        let hits: Vec<SearchHit> = ranked
            .into_iter()
            .skip(cursor)
            .take(max_results)
            .map(|(meta, _, score)| SearchHit { meta, score })
            .collect();
        let end = cursor.saturating_add(hits.len());
        SearchResults {
            hits,
            next_cursor: (end < total).then_some(end),
            terms,
            corrected,
        }
    }
}
