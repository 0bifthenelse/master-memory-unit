use crate::prompt_grammar::PromptCommand;
use mmu_core::listing::{with_listing, Listing};
use mmu_core::path_policy::PathPolicy;
use mmu_core::persistent::{MemoryStore, StoreError};
use mmu_core::record::MemoryRecord;
use mmu_core::search::cache::SearchCache;
use mmu_core::short_memory::{dedicated::redis_addr, ShortMemoryClient};
use mmu_core::{matching_lines, ContentEdit, EditedRecord, RecordEdit};
use std::path::Path;

const PROMPT_AGENT: &str = "agent:memory_unit_prompt";
const MAX_HITS: usize = 10;
const SNIPPET_BYTES: usize = 160;

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHitView {
    pub path: String,
    pub score: f32,
    pub summary: String,
    pub snippet: String,
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq)]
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
        key_count: u64,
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
                        "  {path}  score={score:.1}  rev={revision:08}\n    {summary}\n    ...{snippet}...\n",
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

fn search_response(store: &MemoryStore, query: &str) -> PromptResponse {
    let mut search = SearchCache::default();
    let index = match search.fresh(store, &PathPolicy::new(store.root())) {
        Ok((index, _, _)) => index,
        Err(e) => return PromptResponse::Error(e),
    };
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
            .iter()
            .map(|hit| SearchHitView {
                path: hit.meta.path.clone(),
                score: hit.score,
                summary: hit.meta.summary.clone(),
                snippet: matching_lines(&hit.meta.content, &results.terms, SNIPPET_BYTES),
                revision: hit.meta.revision,
            })
            .collect(),
    }
}

fn listing_response(
    store: &MemoryStore,
    search: &mut SearchCache,
    namespace: &str,
    show: impl FnOnce(&Listing) -> PromptResponse,
) -> PromptResponse {
    let policy = PathPolicy::new(store.root());
    with_listing(store, &policy, search, namespace, show).unwrap_or_else(PromptResponse::Error)
}

/// Executes a parsed `PromptCommand` against the given store using only
/// deterministic local retrieval and mutation primitives.
/// Search-shaped commands that find nothing return `NoMatch` explicitly.
pub fn execute_command(cmd: &PromptCommand, store: &MemoryStore) -> PromptResponse {
    match cmd {
        PromptCommand::List { namespace } => {
            listing_response(store, &mut SearchCache::default(), namespace, |listing| {
                let rows = listing.rows.values();
                PromptResponse::Listing {
                    namespace: listing.namespace.to_string(),
                    entries: rows
                        .map(|row| {
                            let kind = if row.is_dir { "Dir" } else { "Memory" };
                            let [kind, name, summary] =
                                [kind, row.name, row.summary].map(str::to_string);
                            (kind, name, summary)
                        })
                        .collect(),
                }
            })
        }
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
        PromptCommand::Index { namespace } => {
            let mut search = SearchCache::default();
            if let Err(e) = search.reindex(store, &PathPolicy::new(store.root())) {
                return PromptResponse::Error(e);
            }
            listing_response(store, &mut search, namespace, |listing| {
                PromptResponse::IndexRebuilt {
                    namespace: listing.namespace.to_string(),
                    direct_dir_count: listing.dir_count as u64,
                    direct_memory_count: listing.memory_count as u64,
                    recursive_memory_count: listing.record_count,
                }
            })
        }
        PromptCommand::Stats => {
            listing_response(store, &mut SearchCache::default(), "", |listing| {
                PromptResponse::StatsReport {
                    recursive_memory_count: listing.record_count,
                    recursive_bytes: listing.bytes,
                    recursive_tokens: listing.tokens,
                }
            })
        }
        PromptCommand::CacheStats => {
            match redis_addr().and_then(|addr| ShortMemoryClient::new(&addr)) {
                Ok(mut redis) => match redis.memory_stats() {
                    Ok(stats) => {
                        let key_count = redis.dbsize().unwrap_or(0);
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
            let record = MemoryRecord::new(
                path.clone(),
                PROMPT_AGENT.to_string(),
                content.chars().take(80).collect(),
                Vec::new(),
                content.clone(),
            );
            let rel = Path::new(&path);
            match store.create_record(rel, &record) {
                Ok(()) => PromptResponse::Written {
                    path: record.path,
                    revision: record.revision,
                    content_sha256: record.content_sha256,
                },
                Err(StoreError::AlreadyExists(_)) => PromptResponse::Error(format!(
                    "record already exists at '{path}' (use append instead)"
                )),
                Err(e) => PromptResponse::Error(e.to_string()),
            }
        }
        PromptCommand::Append { path, content } => {
            let rel = Path::new(path);
            let Ok(current) = store.read_record(rel) else {
                return PromptResponse::NoMatch {
                    query: path.clone(),
                };
            };
            let edit = RecordEdit {
                content: ContentEdit::Append(content),
                ..RecordEdit::default()
            };
            match store.edit_record(rel, current.revision, edit, PROMPT_AGENT) {
                Ok(EditedRecord { record, .. }) => PromptResponse::Appended {
                    path: record.path,
                    revision: record.revision,
                    content_sha256: record.content_sha256,
                },
                Err(e) => PromptResponse::Error(e.to_string()),
            }
        }
        PromptCommand::Forget { path } => {
            let rel = Path::new(path);
            let Ok(trashed) = store.trash_record(rel) else {
                return PromptResponse::NoMatch {
                    query: path.clone(),
                };
            };
            PromptResponse::Trashed {
                path: path.clone(),
                trashed_path: trashed.to_string_lossy().to_string(),
            }
        }
        PromptCommand::Restore { path } => {
            let rel = Path::new(path);
            if store.restore_record(rel).is_err() {
                return PromptResponse::NoMatch {
                    query: path.clone(),
                };
            }
            PromptResponse::Restored { path: path.clone() }
        }
        PromptCommand::Help => PromptResponse::Help(HELP_TEXT.to_string()),
        PromptCommand::Exit => PromptResponse::Help(String::new()),
        PromptCommand::Unrecognized { raw } => {
            PromptResponse::Error(format!("unrecognized command: '{raw}' (try 'help')"))
        }
    }
}

#[cfg(test)]
mod tests;
