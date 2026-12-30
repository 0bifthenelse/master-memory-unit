use super::*;
use std::path::{Path, PathBuf};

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
