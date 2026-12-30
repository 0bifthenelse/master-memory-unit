use crate::persistent::atomic_write_bytes;
use crate::record::{content_hash, now_rfc3339};
use crate::search::SearchIndex;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;

pub const CONTEXT_PACK_DIR_PREFIX: &str = "PACK_";
const DEFAULT_TTL_SECONDS: u64 = 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextChunk {
    pub path: String,
    pub revision: u32,
    pub content_sha256: String,
    pub summary: String,
    pub excerpt: String,
    pub token_estimate: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextPack {
    pub cache_key: String,
    pub query_fingerprint: String,
    pub namespace_filter: Option<String>,
    pub tag_filter: Option<String>,
    pub chunks: Vec<ContextChunk>,
    pub estimated_tokens: u64,
    pub created_at: String,
    pub last_access: String,
    pub ttl_seconds: u64,
    pub dependency_fingerprint: String,
}

fn normalize_query(query: &str) -> String {
    query
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn compute_cache_key(
    normalized_query: &str,
    namespace_filter: Option<&str>,
    tag_filter: Option<&str>,
) -> String {
    let composite = format!(
        "{normalized_query}|ns={}|tag={}",
        namespace_filter.unwrap_or(""),
        tag_filter.unwrap_or(""),
    );
    content_hash(&composite)
}

pub fn compute_dependency_fingerprint(index: &SearchIndex) -> String {
    let mut parts: Vec<String> = index
        .records()
        .map(|meta| format!("{}:{}:{}", meta.path, meta.revision, meta.content_sha256))
        .collect();
    parts.sort();
    content_hash(&parts.join(","))
}

/// Builds a minimal, ranked, deduplicated context pack for `query`. Chunks
/// carry full stored record content; nothing is synthesized. Selection is
/// greedy under `max_tokens`: a chunk that does not fit is skipped, but the
/// first chunk is always included. Exact-duplicate content is skipped.
pub fn build_context_pack(
    index: &SearchIndex,
    query: &str,
    tag_filter: Option<&str>,
    namespace_filter: Option<&str>,
    max_tokens: u64,
    max_results: usize,
) -> ContextPack {
    let normalized_query = normalize_query(query);
    let results = index.search_ranked(query, tag_filter, namespace_filter, max_results.max(1), 0);

    let mut chunks = Vec::new();
    let mut seen_hashes: BTreeSet<String> = BTreeSet::new();
    let mut budget_used = 0u64;

    for hit in &results.hits {
        let Some(meta) = index.exact_path(&hit.path) else {
            continue;
        };
        if !meta.content_sha256.is_empty() && seen_hashes.contains(&meta.content_sha256) {
            continue;
        }

        let excerpt = meta.content.clone();
        let chunk_tokens = (excerpt.len() as u64).div_ceil(4);
        if budget_used + chunk_tokens > max_tokens && !chunks.is_empty() {
            continue;
        }

        budget_used += chunk_tokens;
        if !meta.content_sha256.is_empty() {
            seen_hashes.insert(meta.content_sha256.clone());
        }

        chunks.push(ContextChunk {
            path: meta.path.clone(),
            revision: meta.revision,
            content_sha256: meta.content_sha256.clone(),
            summary: meta.summary.clone(),
            excerpt,
            token_estimate: chunk_tokens,
        });
    }

    let cache_key = compute_cache_key(&normalized_query, namespace_filter, tag_filter);
    let dependency_fingerprint = compute_dependency_fingerprint(index);
    let timestamp = now_rfc3339();

    ContextPack {
        cache_key,
        query_fingerprint: normalized_query,
        namespace_filter: namespace_filter.map(|s| s.to_string()),
        tag_filter: tag_filter.map(|s| s.to_string()),
        chunks,
        estimated_tokens: budget_used,
        created_at: timestamp.clone(),
        last_access: timestamp,
        ttl_seconds: DEFAULT_TTL_SECONDS,
        dependency_fingerprint,
    }
}

impl ContextPack {
    pub fn is_fresh(&self, index: &SearchIndex) -> bool {
        self.dependency_fingerprint == compute_dependency_fingerprint(index)
            && self.chunks.iter().all(|chunk| {
                index.exact_path(&chunk.path).is_some_and(|meta| {
                    meta.revision == chunk.revision && meta.content_sha256 == chunk.content_sha256
                })
            })
    }

    pub fn touch_access(&mut self) {
        self.last_access = now_rfc3339();
    }

    pub fn serialize(&self) -> String {
        let mut out = format!(
            "TYPE=CONTEXT_PACK\n\
             CACHE_KEY={cache_key}\n\
             QUERY_FINGERPRINT={query_fingerprint}\n\
             NAMESPACE_FILTER={namespace_filter}\n\
             TAG_FILTER={tag_filter}\n\
             ESTIMATED_TOKENS={estimated_tokens}\n\
             CREATED_AT={created_at}\n\
             LAST_ACCESS={last_access}\n\
             TTL_SECONDS={ttl_seconds}\n\
             DEPENDENCY_FINGERPRINT={dependency_fingerprint}\n\
             CHUNKS_BEGIN\n",
            cache_key = self.cache_key,
            query_fingerprint = self.query_fingerprint,
            namespace_filter = self.namespace_filter.clone().unwrap_or_default(),
            tag_filter = self.tag_filter.clone().unwrap_or_default(),
            estimated_tokens = self.estimated_tokens,
            created_at = self.created_at,
            last_access = self.last_access,
            ttl_seconds = self.ttl_seconds,
            dependency_fingerprint = self.dependency_fingerprint,
        );
        for chunk in &self.chunks {
            out.push_str(&format!(
                "{path}\t{revision:08}\t{hash}\t{tokens}\t{summary_len}\n{summary}\n{excerpt_len}\n{excerpt}\n",
                path = chunk.path,
                revision = chunk.revision,
                hash = chunk.content_sha256,
                tokens = chunk.token_estimate,
                summary_len = chunk.summary.len(),
                summary = chunk.summary,
                excerpt_len = chunk.excerpt.len(),
                excerpt = chunk.excerpt,
            ));
        }
        out.push_str("CHUNKS_END\n");
        out
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (header, rest) = raw.split_once("CHUNKS_BEGIN\n")?;
        let chunks_block = rest.strip_suffix("CHUNKS_END\n")?;

        let mut cache_key = String::new();
        let mut query_fingerprint = String::new();
        let mut namespace_filter = String::new();
        let mut tag_filter = String::new();
        let mut estimated_tokens = 0u64;
        let mut created_at = String::new();
        let mut last_access = String::new();
        let mut ttl_seconds = DEFAULT_TTL_SECONDS;
        let mut dependency_fingerprint = String::new();

        for line in header.lines() {
            let (key, value) = line.split_once('=')?;
            match key {
                "CACHE_KEY" => cache_key = value.to_string(),
                "QUERY_FINGERPRINT" => query_fingerprint = value.to_string(),
                "NAMESPACE_FILTER" => namespace_filter = value.to_string(),
                "TAG_FILTER" => tag_filter = value.to_string(),
                "ESTIMATED_TOKENS" => estimated_tokens = value.parse().ok()?,
                "CREATED_AT" => created_at = value.to_string(),
                "LAST_ACCESS" => last_access = value.to_string(),
                "TTL_SECONDS" => ttl_seconds = value.parse().ok()?,
                "DEPENDENCY_FINGERPRINT" => dependency_fingerprint = value.to_string(),
                "TYPE" => {}
                _ => {}
            }
        }

        let mut chunks = Vec::new();
        let mut cursor = chunks_block;
        while !cursor.is_empty() {
            let (meta_line, remainder) = cursor.split_once('\n')?;
            let fields: Vec<&str> = meta_line.splitn(5, '\t').collect();
            if fields.len() != 5 {
                return None;
            }
            let summary_len: usize = fields[4].parse().ok()?;
            let (summary, remainder) = remainder.split_at_checked(summary_len)?;
            let remainder = remainder.strip_prefix('\n')?;
            let (excerpt_len_line, remainder) = remainder.split_once('\n')?;
            let excerpt_len: usize = excerpt_len_line.parse().ok()?;
            let (excerpt, remainder) = remainder.split_at_checked(excerpt_len)?;
            cursor = remainder.strip_prefix('\n').unwrap_or(remainder);

            chunks.push(ContextChunk {
                path: fields[0].to_string(),
                revision: fields[1].parse().ok()?,
                content_sha256: fields[2].to_string(),
                token_estimate: fields[3].parse().ok()?,
                summary: summary.to_string(),
                excerpt: excerpt.to_string(),
            });
        }

        Some(ContextPack {
            cache_key,
            query_fingerprint,
            namespace_filter: if namespace_filter.is_empty() {
                None
            } else {
                Some(namespace_filter)
            },
            tag_filter: if tag_filter.is_empty() {
                None
            } else {
                Some(tag_filter)
            },
            chunks,
            estimated_tokens,
            created_at,
            last_access,
            ttl_seconds,
            dependency_fingerprint,
        })
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let filename = format!("{CONTEXT_PACK_DIR_PREFIX}{}", &self.cache_key[..16]);
        atomic_write_bytes(dir, &filename, self.serialize().as_bytes())
    }

    pub fn load(dir: &Path, cache_key: &str) -> io::Result<Self> {
        let filename = format!("{CONTEXT_PACK_DIR_PREFIX}{}", &cache_key[..16]);
        let raw = std::fs::read_to_string(dir.join(filename))?;
        Self::parse(&raw)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed context pack"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_policy::PathPolicy;
    use crate::persistent::MemoryStore;
    use crate::record::MemoryRecord;
    use std::path::PathBuf;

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

    fn seed(store: &MemoryStore, rel: &str, tags: &[&str], content: &str) {
        let record = MemoryRecord::new(
            rel.to_string(),
            "agent:pi".to_string(),
            format!("summary for {rel}").to_uppercase(),
            tags.iter().map(|t| t.to_string()).collect(),
            content.to_string(),
        );
        store.write_record_atomic(Path::new(rel), &record).unwrap();
    }

    #[test]
    fn builds_pack_with_verbatim_excerpts_and_real_hashes() {
        let (store, dir) = temp_store();
        seed(
            &store,
            "blockchain/security/audit/REENTRANCY",
            &["security"],
            "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE",
        );
        let index =
            SearchIndex::build_from_store_with_policy(&store, &PathPolicy::new(store.root()))
                .unwrap();

        let pack = build_context_pack(&index, "reentrancy withdraw", None, None, 500, 10);
        assert_eq!(pack.chunks.len(), 1);
        let chunk = &pack.chunks[0];
        assert_eq!(chunk.path, "blockchain/security/audit/REENTRANCY");
        assert!(!chunk.content_sha256.is_empty());
        let record = store
            .read_record(Path::new("blockchain/security/audit/REENTRANCY"))
            .unwrap();
        assert!(record.content.contains(&chunk.excerpt) || chunk.excerpt == record.content);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn respects_token_budget() {
        let (store, dir) = temp_store();
        for i in 0..20 {
            seed(&store, &format!("a/RECORD_{i}"), &[], &"NEEDLE ".repeat(50));
        }
        let index =
            SearchIndex::build_from_store_with_policy(&store, &PathPolicy::new(store.root()))
                .unwrap();
        let pack = build_context_pack(&index, "needle", None, None, 60, 20);
        assert!(pack.estimated_tokens <= 60 || pack.chunks.len() == 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cache_key_is_stable_for_same_normalized_query() {
        let key1 = compute_cache_key("reentrancy withdraw", None, Some("security"));
        let key2 = compute_cache_key("reentrancy withdraw", None, Some("security"));
        let key3 = compute_cache_key("different query", None, Some("security"));
        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
    }

    #[test]
    fn pack_round_trips_through_serialize_and_parse() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &["tag1"], "SEARCHABLE BODY TEXT HERE");
        let index =
            SearchIndex::build_from_store_with_policy(&store, &PathPolicy::new(store.root()))
                .unwrap();
        let pack = build_context_pack(&index, "searchable", None, None, 500, 10);

        let serialized = pack.serialize();
        let parsed = ContextPack::parse(&serialized).unwrap();
        assert_eq!(parsed, pack);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pack_freshness_detects_stale_revision() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &[], "STABLE CONTENT FOR FRESHNESS TEST");
        let index =
            SearchIndex::build_from_store_with_policy(&store, &PathPolicy::new(store.root()))
                .unwrap();
        let pack = build_context_pack(&index, "stable content", None, None, 500, 10);
        assert!(pack.is_fresh(&index));

        store
            .write_with_expected_revision(
                Path::new("a/RECORD"),
                1,
                "MUTATED CONTENT".to_string(),
                "agent:pi",
            )
            .unwrap();
        let updated_index =
            SearchIndex::build_from_store_with_policy(&store, &PathPolicy::new(store.root()))
                .unwrap();
        assert!(!pack.is_fresh(&updated_index));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exact_duplicate_content_is_deduplicated() {
        let (store, dir) = temp_store();
        seed(&store, "a/ONE", &[], "DUPLICATE PAYLOAD TEXT NEEDLE");
        seed(&store, "a/TWO", &[], "DUPLICATE PAYLOAD TEXT NEEDLE");
        let index =
            SearchIndex::build_from_store_with_policy(&store, &PathPolicy::new(store.root()))
                .unwrap();
        let pack = build_context_pack(&index, "duplicate payload", None, None, 5000, 10);
        assert_eq!(pack.chunks.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_and_load_round_trip() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &[], "LOADABLE PACK CONTENT");
        let index =
            SearchIndex::build_from_store_with_policy(&store, &PathPolicy::new(store.root()))
                .unwrap();
        let pack = build_context_pack(&index, "loadable", None, None, 500, 10);

        let pack_dir = dir.join("internal_context_test");
        std::fs::create_dir_all(&pack_dir).unwrap();
        pack.save(&pack_dir).unwrap();
        let loaded = ContextPack::load(&pack_dir, &pack.cache_key).unwrap();
        assert_eq!(loaded, pack);
        std::fs::remove_dir_all(&dir).ok();
    }
}
