use super::cache::SearchCache;
use super::snapshot::{load_snapshot, save_snapshot};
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

fn index_of(store: &MemoryStore) -> SearchIndex {
    SearchIndex::build_from_store_with_policy(store, &PathPolicy::new(store.root())).unwrap()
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

    let index = index_of(&store);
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

    let index = index_of(&store);
    let results = index.search_ranked("shared", Some("Alpha"), None, 10, 0);
    assert_eq!(results.hits.len(), 1);
    assert_eq!(results.hits[0].path, "a/ONE");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn pagination_bounds_results_and_returns_cursor() {
    let (store, dir) = temp_store();
    for i in 0..5 {
        seed(&store, &format!("a/RECORD_{i}"), &[], "COMMON TOKEN NEEDLE");
    }
    let index = index_of(&store);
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
    let mut index = index_of(&store);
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
    index.insert(PathMeta::from_record("a/LONG", &record));
    let hit = &index.search_ranked("needle", None, None, 1, 0).hits[0];
    assert!(hit.snippet.contains("needle"), "{}", hit.snippet);

    index.remove_path("a/LONG");
    assert!(index
        .search_ranked("needle", None, None, 10, 0)
        .hits
        .is_empty());
    assert!(!index.terms.contains_key("needle"));
    assert!(index.exact_path("a/LONG").is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn score_counts_occurrences_and_boosts() {
    let (store, dir) = temp_store();
    seed(&store, "a/NEEDLE", &["needle"], "needle Needle hay");
    let hit = &index_of(&store)
        .search_ranked("needle", None, None, 1, 0)
        .hits[0];
    // 2 in the text, 5 for the path, 3 for the summary (it repeats the path), 3 for the tag.
    assert_eq!(hit.score, 13);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_replaced_record_leaves_no_old_terms_and_reuses_its_slot() {
    let (store, dir) = temp_store();
    seed(&store, "a/ONE", &[], "first");
    seed(&store, "a/TWO", &[], "second");
    let mut index = index_of(&store);
    let mut changed = index.exact_path("a/ONE").unwrap().clone();
    changed.content = "third".to_string();
    index.insert(changed);
    let paths = |query: &str| -> Vec<String> {
        let hits = index.search_ranked(query, None, None, 10, 0).hits;
        hits.into_iter().map(|hit| hit.path).collect()
    };
    assert!(paths("first").is_empty());
    assert_eq!(paths("third"), ["a/ONE"]);
    assert_eq!(paths("second"), ["a/TWO"]);
    assert_eq!((index.len(), index.records.len()), (2, 2));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn snapshot_loads_only_for_its_generation() {
    let (store, dir) = temp_store();
    seed(&store, "a/RECORD", &["tag"], "SEARCHABLE\nBODY \u{e9}");
    seed(&store, "a/SECOND", &[], "");
    save_snapshot(&dir, 42, &index_of(&store)).unwrap();
    let loaded = load_snapshot(&dir, 42).unwrap();
    assert!(loaded.records().eq(index_of(&store).records()));
    assert_eq!(
        loaded.search_ranked("body", None, None, 10, 0).hits.len(),
        1
    );
    assert!(load_snapshot(&dir, 4).is_none());
    assert!(load_snapshot(&dir, 43).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn malformed_and_old_snapshots_are_refused() {
    let (_, dir) = temp_store();
    let old_nine_fields =
        "PATHS_BEGIN\na/R\ta\t00000001\t1\t1\tT\tH\t\tS\nPATHS_END\nCONTENT_BEGIN\nCONTENT_END\n";
    let cut_content = "PATHS_BEGIN\nPATHS_END\nCONTENT_BEGIN\na/R\t99\nshort\nCONTENT_END\n";
    for body in ["", "PATHS_BEGIN\n", old_nine_fields, cut_content] {
        let raw = format!("TYPE=SEARCH_INDEX\nGENERATION=3\n{body}");
        std::fs::write(dir.join(SEARCH_INDEX_FILE_NAME), raw).unwrap();
        assert!(load_snapshot(&dir, 3).is_none(), "{body}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_cold_cache_applies_a_change_to_the_saved_snapshot() {
    let (store, dir) = temp_store();
    let policy = PathPolicy::new(store.root());
    seed(&store, "a/ONE", &[], "first");
    assert_eq!(
        SearchCache::default().fresh(&store, &policy).unwrap().1,
        "rebuilt"
    );

    let before = store.search_generation().unwrap();
    seed(&store, "a/TWO", &[], "second");
    let record = store.read_record(Path::new("a/TWO")).unwrap();
    let change = vec![("a/TWO".to_string(), Some(record))];
    let mut writer = SearchCache::default();
    writer.apply_changes(&store, before, 1, change);
    assert_eq!(writer.fresh(&store, &policy).unwrap().1, "memory");

    let mut reader = SearchCache::default();
    let (index, source, generation) = reader.fresh(&store, &policy).unwrap();
    assert_eq!((source, generation), ("persisted", before + 1));
    assert!(index.records().eq(index_of(&store).records()));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_change_after_an_unknown_write_forces_a_rebuild() {
    let (store, dir) = temp_store();
    let policy = PathPolicy::new(store.root());
    let mut cache = SearchCache::default();
    cache.fresh(&store, &policy).unwrap();

    let before = store.search_generation().unwrap();
    seed(&store, "a/UNKNOWN", &[], "from a different process");
    seed(&store, "a/OWN", &[], "own");
    let record = store.read_record(Path::new("a/OWN")).unwrap();
    cache.apply_changes(&store, before, 1, vec![("a/OWN".to_string(), Some(record))]);
    let (index, source, _) = cache.fresh(&store, &policy).unwrap();
    assert_eq!((source, index.len()), ("rebuilt", 2));
    std::fs::remove_dir_all(&dir).ok();
}
