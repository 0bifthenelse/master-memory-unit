//! Context pack: the best records for a query within a token budget.
use crate::search::{matching_lines, PathMeta, SearchIndex};
use std::borrow::Cow;

const BYTES_PER_TOKEN: u64 = 4;
/// The best hits come complete. The others only show why they match.
const FULL_RECORDS: usize = 2;
const PARTIAL_BYTES: usize = 300;
/// Below this size, an excerpt says too little for its cost.
const MIN_EXCERPT_BYTES: usize = 80;
/// Hits with a smaller share of the best score are mostly noise.
pub(crate) const MIN_SCORE_SHARE: f32 = 0.4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextChunk<'a> {
    pub meta: &'a PathMeta,
    /// The complete text, borrowed, or the matching lines, owned.
    pub excerpt: Cow<'a, str>,
    pub token_estimate: u64,
}

impl ContextChunk<'_> {
    /// True when `excerpt` leaves out lines of the record.
    pub fn is_partial(&self) -> bool {
        matches!(self.excerpt, Cow::Owned(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContextPack<'a> {
    pub chunks: Vec<ContextChunk<'a>>,
    pub estimated_tokens: u64,
    /// As in `SearchResults`.
    pub corrected: Vec<String>,
}

/// The best records for `query`, never more than `max_tokens`. Records with equal text come once.
pub fn build_context_pack<'a>(
    index: &'a SearchIndex,
    query: &str,
    tag_filter: Option<&str>,
    namespace_filter: Option<&str>,
    max_tokens: u64,
    max_results: usize,
) -> ContextPack<'a> {
    let results = index.search_ranked(query, tag_filter, namespace_filter, max_results.max(1), 0);
    let best_score = results.hits.iter().map(|hit| hit.score).fold(0.0, f32::max);
    let mut pack = ContextPack::default();

    for hit in &results.hits {
        let meta = hit.meta;
        if hit.score < best_score * MIN_SCORE_SHARE || pack.has_text_of(meta) {
            continue;
        }
        let tokens_left = max_tokens - pack.estimated_tokens;
        let mut limit = tokens_left.saturating_mul(BYTES_PER_TOKEN) as usize;
        if pack.chunks.len() >= FULL_RECORDS {
            limit = limit.min(PARTIAL_BYTES);
        }
        if limit < MIN_EXCERPT_BYTES {
            break;
        }
        let excerpt = if meta.content.len() <= limit {
            Cow::Borrowed(meta.content.as_str())
        } else {
            Cow::Owned(matching_lines(&meta.content, &results.terms, limit))
        };
        let token_estimate = (excerpt.len() as u64).div_ceil(BYTES_PER_TOKEN);
        pack.estimated_tokens += token_estimate;
        pack.chunks.push(ContextChunk {
            meta,
            excerpt,
            token_estimate,
        });
    }
    pack.corrected = results.corrected;
    pack
}

impl ContextPack<'_> {
    fn has_text_of(&self, meta: &PathMeta) -> bool {
        !meta.content_sha256.is_empty()
            && self
                .chunks
                .iter()
                .any(|chunk| chunk.meta.content_sha256 == meta.content_sha256)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_policy::PathPolicy;
    use crate::persistent::MemoryStore;
    use crate::record::MemoryRecord;
    use std::path::{Path, PathBuf};

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_context_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    fn seed(store: &MemoryStore, rel: &str, content: &str) {
        let record = MemoryRecord::new(
            rel.to_string(),
            "agent:pi".to_string(),
            format!("summary for {rel}").to_uppercase(),
            Vec::new(),
            content.to_string(),
        );
        store.write_record_atomic(Path::new(rel), &record).unwrap();
    }

    fn index_of(store: &MemoryStore) -> SearchIndex {
        SearchIndex::build_from_store_with_policy(store, &PathPolicy::new(store.root())).unwrap()
    }

    #[test]
    fn a_short_record_comes_with_its_real_text() {
        let (store, dir) = temp_store();
        let path = "blockchain/security/audit/REENTRANCY";
        seed(
            &store,
            path,
            "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE",
        );
        let index = index_of(&store);
        let pack = build_context_pack(&index, "reentrancy withdraw", None, None, 500, 10);
        assert_eq!(pack.chunks.len(), 1);
        let chunk = &pack.chunks[0];
        let record = store.read_record(Path::new(path)).unwrap();
        assert_eq!(chunk.meta.path, path);
        assert_eq!(chunk.excerpt, record.content);
        assert_eq!(chunk.meta.content_sha256, record.content_sha256);
        assert!(!chunk.is_partial());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn respects_token_budget() {
        let (store, dir) = temp_store();
        for i in 0..20 {
            let content = format!("{}{i}", "NEEDLE ".repeat(50));
            seed(&store, &format!("a/RECORD_{i}"), &content);
        }
        let index = index_of(&store);
        let pack = build_context_pack(&index, "needle", None, None, 60, 20);
        assert_eq!(pack.chunks.len(), 1);
        assert!(pack.estimated_tokens <= 60, "{}", pack.estimated_tokens);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exact_duplicate_content_is_deduplicated() {
        let (store, dir) = temp_store();
        seed(&store, "a/ONE", "DUPLICATE PAYLOAD TEXT NEEDLE");
        seed(&store, "a/TWO", "DUPLICATE PAYLOAD TEXT NEEDLE");
        let index = index_of(&store);
        let pack = build_context_pack(&index, "duplicate payload", None, None, 5000, 10);
        assert_eq!(pack.chunks.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn only_the_first_two_records_are_complete() {
        let (store, dir) = temp_store();
        for name in ["ONE", "TWO", "THREE", "FOUR"] {
            let line = format!("needle {name} and other words\n");
            let mut content = line.repeat(1000 / line.len() + 1);
            content.truncate(1000);
            seed(&store, &format!("a/{name}"), &content);
        }
        let index = index_of(&store);
        let pack = build_context_pack(&index, "needle", None, None, 2000, 8);
        let is_partial: Vec<bool> = pack.chunks.iter().map(ContextChunk::is_partial).collect();
        assert_eq!(is_partial, [false, false, true, true]);
        for chunk in &pack.chunks[2..] {
            assert!(chunk.excerpt.contains("needle"));
            assert!(chunk.excerpt.len() <= PARTIAL_BYTES);
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
