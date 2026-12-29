use crate::prompt_grammar::PromptCommand;
use mmu_core::index::{regenerate_index, update_index_and_ancestors};
use mmu_core::path_policy::PathPolicy;
use mmu_core::persistent::MemoryStore;
use mmu_core::record::MemoryRecord;
use mmu_core::search::SearchIndex;
use mmu_core::short_memory::ShortMemoryClient;
use std::path::Path;

const PROMPT_AGENT: &str = "agent:memory_unit_prompt";
const MAX_HITS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHitView {
    pub path: String,
    pub score: u32,
    pub summary: String,
    pub snippet: String,
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptResponse {
    Listing {
        namespace: String,
        entries: Vec<(String, String, String)>,
    },
    RecordShown {
        path: String,
        revision: u32,
        content_sha256: String,
        summary: String,
        tags: Vec<String>,
        content: String,
    },
    SearchResults {
        query: String,
        hits: Vec<SearchHitView>,
    },
    NoMatch {
        query: String,
    },
    IndexRebuilt {
        namespace: String,
        direct_dir_count: u64,
        direct_memory_count: u64,
        recursive_memory_count: u64,
    },
    StatsReport {
        recursive_memory_count: u64,
        recursive_bytes: u64,
        recursive_tokens: u64,
    },
    CacheStatsReport {
        used_memory_bytes: Option<u64>,
        maxmemory_bytes: Option<u64>,
        maxmemory_policy: Option<String>,
        evicted_keys: Option<u64>,
        key_count: usize,
    },
    Written {
        path: String,
        revision: u32,
        content_sha256: String,
    },
    Appended {
        path: String,
        revision: u32,
        content_sha256: String,
    },
    Trashed {
        path: String,
        trashed_path: String,
    },
    Restored {
        path: String,
    },
    Help(String),
    Error(String),
}

impl PromptResponse {
    pub fn render_text(&self) -> String {
        match self {
            PromptResponse::Listing { namespace, entries } => {
                let mut out = format!("namespace: {namespace}\n");
                for (kind, name, summary) in entries {
                    out.push_str(&format!("  [{kind}] {name}  {summary}\n"));
                }
                if entries.is_empty() {
                    out.push_str("  (empty)\n");
                }
                out
            }
            PromptResponse::RecordShown {
                path,
                revision,
                content_sha256,
                summary,
                tags,
                content,
            } => format!(
                "PATH={path}\nREVISION={revision:08}\nCONTENT_SHA256={content_sha256}\nSUMMARY={summary}\nTAGS={tags}\n---\n{content}\n",
                tags = tags.join(","),
            ),
            PromptResponse::SearchResults { query, hits } => {
                let mut out = format!("query: {query}\n");
                for hit in hits {
                    out.push_str(&format!(
                        "  {path}  score={score}  rev={revision:08}\n    {summary}\n    ...{snippet}...\n",
                        path = hit.path,
                        score = hit.score,
                        revision = hit.revision,
                        summary = hit.summary,
                        snippet = hit.snippet,
                    ));
                }
                out
            }
            PromptResponse::NoMatch { query } => {
                format!("no stored memory matched '{query}'\n")
            }
            PromptResponse::IndexRebuilt {
                namespace,
                direct_dir_count,
                direct_memory_count,
                recursive_memory_count,
            } => format!(
                "reindexed '{namespace}': {direct_dir_count} direct dirs, {direct_memory_count} direct records, {recursive_memory_count} recursive records\n"
            ),
            PromptResponse::StatsReport {
                recursive_memory_count,
                recursive_bytes,
                recursive_tokens,
            } => format!(
                "records={recursive_memory_count} bytes={recursive_bytes} tokens={recursive_tokens}\n"
            ),
            PromptResponse::CacheStatsReport {
                used_memory_bytes,
                maxmemory_bytes,
                maxmemory_policy,
                evicted_keys,
                key_count,
            } => format!(
                "cache used_bytes={used_memory_bytes:?} max_bytes={maxmemory_bytes:?} policy={maxmemory_policy:?} evicted_keys={evicted_keys:?} key_count={key_count}\n"
            ),
            PromptResponse::Written {
                path,
                revision,
                content_sha256,
            } => format!("remembered '{path}' (revision {revision:08}, hash {content_sha256})\n"),
            PromptResponse::Appended {
                path,
                revision,
                content_sha256,
            } => format!("appended to '{path}' (revision {revision:08}, hash {content_sha256})\n"),
            PromptResponse::Trashed { path, trashed_path } => {
                format!("forgot '{path}' -> moved to '{trashed_path}'\n")
            }
            PromptResponse::Restored { path } => format!("restored '{path}'\n"),
            PromptResponse::Help(text) => text.clone(),
            PromptResponse::Error(message) => format!("error: {message}\n"),
        }
    }
}

const HELP_TEXT: &str = "\
Deterministic commands (no AI, no generated answers):
  list <namespace>
  show <path>
  find <term>
  search <terms>
  what do I know about <term>?
  where is <term> stored?
  remember <namespace> <name> <content>
  append <path> <content>
  forget <path>
  restore <path>
  index <namespace>
  stats
  cache stats
  help
  exit
";

fn build_search_index(store: &MemoryStore) -> SearchIndex {
    {
        let policy = PathPolicy::new(store.root());
        SearchIndex::build_from_store_with_policy(store, &policy).unwrap_or_default()
    }
}

fn search_response(store: &MemoryStore, query: &str) -> PromptResponse {
    let index = build_search_index(store);
    let results = index.search_ranked(query, None, None, MAX_HITS, 0);
    if results.hits.is_empty() {
        return PromptResponse::NoMatch {
            query: query.to_string(),
        };
    }
    PromptResponse::SearchResults {
        query: query.to_string(),
        hits: results
            .hits
            .into_iter()
            .map(|h| SearchHitView {
                path: h.path,
                score: h.score,
                summary: h.summary,
                snippet: h.snippet,
                revision: h.revision,
            })
            .collect(),
    }
}

/// Executes a parsed `PromptCommand` against the given store using only
/// deterministic local retrieval and mutation primitives.
/// Search-shaped commands that find nothing return `NoMatch` explicitly.
pub fn execute_command(cmd: &PromptCommand, store: &MemoryStore) -> PromptResponse {
    match cmd {
        PromptCommand::List { namespace } => match regenerate_index(store, Path::new(namespace)) {
            Ok(index) => PromptResponse::Listing {
                namespace: index.namespace,
                entries: index
                    .entries
                    .into_iter()
                    .map(|e| (format!("{:?}", e.kind), e.name, e.summary))
                    .collect(),
            },
            Err(e) => PromptResponse::Error(e.to_string()),
        },
        PromptCommand::Show { path } => match store.read_record(Path::new(path)) {
            Ok(record) => PromptResponse::RecordShown {
                path: record.path,
                revision: record.revision,
                content_sha256: record.content_sha256,
                summary: record.summary,
                tags: record.tags,
                content: record.content,
            },
            Err(_) => PromptResponse::NoMatch {
                query: path.clone(),
            },
        },
        PromptCommand::Find { term } => search_response(store, term),
        PromptCommand::Search { terms } => search_response(store, terms),
        PromptCommand::WhatDoIKnowAbout { term } => search_response(store, term),
        PromptCommand::WhereIsStored { term } => search_response(store, term),
        PromptCommand::Index { namespace } => match regenerate_index(store, Path::new(namespace)) {
            Ok(index) => PromptResponse::IndexRebuilt {
                namespace: index.namespace,
                direct_dir_count: index.direct_dir_count,
                direct_memory_count: index.direct_memory_count,
                recursive_memory_count: index.recursive_memory_count,
            },
            Err(e) => PromptResponse::Error(e.to_string()),
        },
        PromptCommand::Stats => match regenerate_index(store, Path::new("")) {
            Ok(index) => PromptResponse::StatsReport {
                recursive_memory_count: index.recursive_memory_count,
                recursive_bytes: index.recursive_bytes,
                recursive_tokens: index.recursive_tokens,
            },
            Err(e) => PromptResponse::Error(e.to_string()),
        },
        PromptCommand::CacheStats => {
            let addr = std::env::var("MMU_SHORT_REDIS_ADDR")
                .unwrap_or_else(|_| "redis+unix:///run/mmu-stm/REDIS.SOCK".to_string());
            match ShortMemoryClient::open(&addr) {
                Ok(mut redis) => match redis.memory_stats() {
                    Ok(stats) => {
                        let key_count = redis
                            .scan_keys("MMU:V1:*")
                            .map(|keys| keys.len())
                            .unwrap_or(0);
                        PromptResponse::CacheStatsReport {
                            used_memory_bytes: stats.used_memory_bytes,
                            maxmemory_bytes: stats.maxmemory_bytes,
                            maxmemory_policy: stats.maxmemory_policy,
                            evicted_keys: stats.evicted_keys,
                            key_count,
                        }
                    }
                    Err(e) => PromptResponse::Error(format!("cache stats failed: {e}")),
                },
                Err(e) => PromptResponse::Error(format!("cache unavailable: {e}")),
            }
        }
        // Append uses the current on-disk revision automatically rather than
        // requiring the operator to supply one: the deterministic prompt
        // grammar (unlike the MCP tools) has no revision argument, and this
        // is a local single-operator interface rather than a concurrent
        // multi-agent client, so optimistic-concurrency conflicts are not a
        // realistic concern here.
        PromptCommand::Remember {
            namespace,
            name,
            content,
        } => {
            let path = format!("{namespace}/{name}");
            if store.read_record(Path::new(&path)).is_ok() {
                return PromptResponse::Error(format!(
                    "record already exists at '{path}' (use append instead)"
                ));
            }
            let record = MemoryRecord::new(
                path.clone(),
                PROMPT_AGENT.to_string(),
                content.chars().take(80).collect(),
                Vec::new(),
                content.clone(),
            );
            match store.write_record_atomic(Path::new(&path), &record) {
                Ok(()) => {
                    let dir = Path::new(&path).parent().unwrap_or(Path::new(""));
                    if let Err(e) = update_index_and_ancestors(store, dir) {
                        return PromptResponse::Error(e.to_string());
                    }
                    PromptResponse::Written {
                        path: record.path,
                        revision: record.revision,
                        content_sha256: record.content_sha256,
                    }
                }
                Err(e) => PromptResponse::Error(e.to_string()),
            }
        }
        PromptCommand::Append { path, content } => {
            let current = match store.read_record(Path::new(path)) {
                Ok(r) => r,
                Err(_) => {
                    return PromptResponse::NoMatch {
                        query: path.clone(),
                    }
                }
            };
            let new_content = format!("{}{}", current.content, content);
            match store.write_with_expected_revision(
                Path::new(path),
                current.revision,
                new_content,
                PROMPT_AGENT,
            ) {
                Ok(record) => {
                    let dir = Path::new(path).parent().unwrap_or(Path::new(""));
                    if let Err(e) = update_index_and_ancestors(store, dir) {
                        return PromptResponse::Error(e.to_string());
                    }
                    PromptResponse::Appended {
                        path: record.path,
                        revision: record.revision,
                        content_sha256: record.content_sha256,
                    }
                }
                Err(e) => PromptResponse::Error(e.to_string()),
            }
        }
        PromptCommand::Forget { path } => match store.trash_record(Path::new(path)) {
            Ok(trashed) => {
                let trashed_str = trashed.to_string_lossy().to_string();
                let source_dir = Path::new(path).parent().unwrap_or(Path::new(""));
                let trash_dir = trashed.parent().unwrap_or(Path::new("")).to_path_buf();
                if let Err(e) = update_index_and_ancestors(store, source_dir) {
                    return PromptResponse::Error(e.to_string());
                }
                if let Err(e) = update_index_and_ancestors(store, &trash_dir) {
                    return PromptResponse::Error(e.to_string());
                }
                PromptResponse::Trashed {
                    path: path.clone(),
                    trashed_path: trashed_str,
                }
            }
            Err(_) => PromptResponse::NoMatch {
                query: path.clone(),
            },
        },
        PromptCommand::Restore { path } => match store.restore_record(Path::new(path)) {
            Ok(()) => {
                let dest_dir = Path::new(path).parent().unwrap_or(Path::new(""));
                let trash_dir = Path::new("trash").join(dest_dir);
                if let Err(e) = update_index_and_ancestors(store, dest_dir) {
                    return PromptResponse::Error(e.to_string());
                }
                if let Err(e) = update_index_and_ancestors(store, &trash_dir) {
                    return PromptResponse::Error(e.to_string());
                }
                PromptResponse::Restored { path: path.clone() }
            }
            Err(_) => PromptResponse::NoMatch {
                query: path.clone(),
            },
        },
        PromptCommand::Help => PromptResponse::Help(HELP_TEXT.to_string()),
        PromptCommand::Exit => PromptResponse::Help(String::new()),
        PromptCommand::Unrecognized { raw } => {
            PromptResponse::Error(format!("unrecognized command: '{raw}' (try 'help')"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mmu_core::record::MemoryRecord;
    use std::path::PathBuf;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_prompt_exec_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    fn seed(store: &MemoryStore, rel: &str, tags: &[&str], summary: &str, content: &str) {
        let record = MemoryRecord::new(
            rel.to_string(),
            "agent:test".to_string(),
            summary.to_string(),
            tags.iter().map(|t| t.to_string()).collect(),
            content.to_string(),
        );
        store.write_record_atomic(Path::new(rel), &record).unwrap();
    }

    #[test]
    fn show_returns_exact_stored_record() {
        let (store, dir) = temp_store();
        seed(
            &store,
            "blockchain/security/audit/REENTRANCY",
            &["security"],
            "REENTRANCY NOTES",
            "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE",
        );

        let cmd = PromptCommand::Show {
            path: "blockchain/security/audit/REENTRANCY".to_string(),
        };
        let response = execute_command(&cmd, &store);
        match response {
            PromptResponse::RecordShown { content, .. } => {
                assert_eq!(content, "ATTACKER RE-ENTERS WITHDRAW BEFORE BALANCE UPDATE");
            }
            other => panic!("expected RecordShown, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn what_do_i_know_about_unknown_term_reports_no_match_not_invented() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &[], "S", "UNRELATED CONTENT");

        let cmd = PromptCommand::WhatDoIKnowAbout {
            term: "flux capacitor".to_string(),
        };
        let response = execute_command(&cmd, &store);
        assert_eq!(
            response,
            PromptResponse::NoMatch {
                query: "flux capacitor".to_string()
            }
        );
        assert!(response.render_text().contains("no stored memory matched"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn where_is_stored_finds_a_real_match() {
        let (store, dir) = temp_store();
        seed(
            &store,
            "blockchain/security/audit/ACCESS_CONTROL",
            &["security"],
            "ACCESS CONTROL NOTES",
            "MISSING ONLYOWNER MODIFIER ALLOWS UNAUTHORIZED ACCESS",
        );

        let cmd = PromptCommand::WhereIsStored {
            term: "access control".to_string(),
        };
        let response = execute_command(&cmd, &store);
        match response {
            PromptResponse::SearchResults { hits, .. } => {
                assert_eq!(hits[0].path, "blockchain/security/audit/ACCESS_CONTROL");
            }
            other => panic!("expected SearchResults, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn list_returns_direct_entries() {
        let (store, dir) = temp_store();
        seed(&store, "namespace/ONE", &[], "S1", "C1");
        seed(&store, "namespace/TWO", &[], "S2", "C2");

        let cmd = PromptCommand::List {
            namespace: "namespace".to_string(),
        };
        let response = execute_command(&cmd, &store);
        match response {
            PromptResponse::Listing { entries, .. } => assert_eq!(entries.len(), 2),
            other => panic!("expected Listing, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stats_reflects_stored_records() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &[], "S", "TWELVE CHARS");
        mmu_core::index::update_index_and_ancestors(&store, Path::new("a")).unwrap();

        let response = execute_command(&PromptCommand::Stats, &store);
        match response {
            PromptResponse::StatsReport {
                recursive_memory_count,
                ..
            } => assert_eq!(recursive_memory_count, 1),
            other => panic!("expected StatsReport, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cache_stats_reports_unavailable_or_real_stats_without_fabrication() {
        let (store, dir) = temp_store();
        let response = execute_command(&PromptCommand::CacheStats, &store);
        assert!(matches!(
            response,
            PromptResponse::CacheStatsReport { .. } | PromptResponse::Error(_)
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn remember_creates_a_readable_record() {
        let (store, dir) = temp_store();
        let cmd = PromptCommand::Remember {
            namespace: "blockchain/security/audit".to_string(),
            name: "REENTRANCY".to_string(),
            content: "ATTACKER RE-ENTERS WITHDRAW".to_string(),
        };
        let response = execute_command(&cmd, &store);
        assert!(matches!(response, PromptResponse::Written { .. }));

        let record = store
            .read_record(Path::new("blockchain/security/audit/REENTRANCY"))
            .unwrap();
        assert_eq!(record.content, "ATTACKER RE-ENTERS WITHDRAW");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn remember_on_existing_path_is_rejected_not_overwritten() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &[], "S", "ORIGINAL");

        let cmd = PromptCommand::Remember {
            namespace: "a".to_string(),
            name: "RECORD".to_string(),
            content: "clobber attempt".to_string(),
        };
        let response = execute_command(&cmd, &store);
        assert!(matches!(response, PromptResponse::Error(_)));

        let record = store.read_record(Path::new("a/RECORD")).unwrap();
        assert_eq!(record.content, "ORIGINAL");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn append_concatenates_using_current_revision_automatically() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &[], "S", "HELLO");

        let cmd = PromptCommand::Append {
            path: "a/RECORD".to_string(),
            content: " WORLD".to_string(),
        };
        let response = execute_command(&cmd, &store);
        assert!(matches!(response, PromptResponse::Appended { .. }));

        let record = store.read_record(Path::new("a/RECORD")).unwrap();
        assert_eq!(record.content, "HELLO WORLD");
        assert_eq!(record.revision, 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn append_to_missing_path_reports_no_match() {
        let (store, dir) = temp_store();
        let cmd = PromptCommand::Append {
            path: "a/MISSING".to_string(),
            content: "x".to_string(),
        };
        let response = execute_command(&cmd, &store);
        assert!(matches!(response, PromptResponse::NoMatch { .. }));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn forget_then_restore_round_trips() {
        let (store, dir) = temp_store();
        seed(&store, "a/RECORD", &[], "S", "KEEP ME");

        let forget_response = execute_command(
            &PromptCommand::Forget {
                path: "a/RECORD".to_string(),
            },
            &store,
        );
        assert!(matches!(forget_response, PromptResponse::Trashed { .. }));
        assert!(store.read_record(Path::new("a/RECORD")).is_err());
        assert!(store.read_record(Path::new("trash/a/RECORD")).is_ok());

        let restore_response = execute_command(
            &PromptCommand::Restore {
                path: "a/RECORD".to_string(),
            },
            &store,
        );
        assert!(matches!(restore_response, PromptResponse::Restored { .. }));
        let record = store.read_record(Path::new("a/RECORD")).unwrap();
        assert_eq!(record.content, "KEEP ME");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn forget_missing_path_reports_no_match() {
        let (store, dir) = temp_store();
        let response = execute_command(
            &PromptCommand::Forget {
                path: "a/MISSING".to_string(),
            },
            &store,
        );
        assert!(matches!(response, PromptResponse::NoMatch { .. }));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unrecognized_command_is_an_explicit_error_not_a_guess() {
        let (store, dir) = temp_store();
        let cmd = PromptCommand::Unrecognized {
            raw: "do a barrel roll".to_string(),
        };
        let response = execute_command(&cmd, &store);
        match response {
            PromptResponse::Error(message) => assert!(message.contains("unrecognized")),
            other => panic!("expected Error, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
