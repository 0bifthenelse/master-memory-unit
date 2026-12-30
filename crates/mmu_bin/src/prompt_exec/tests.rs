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
