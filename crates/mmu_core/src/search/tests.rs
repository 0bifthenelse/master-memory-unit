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
    let hit = &results.hits[0];
    assert_eq!(hit.meta.path, "blockchain/security/audit/REENTRANCY");
    assert!(hit.score > 0.0);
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
    assert_eq!(results.hits[0].meta.path, "a/ONE");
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
    assert_eq!(results.hits[0].meta.path, "project/equilibrium/ROUTE_NOTE");
    assert_eq!(results.hits.len(), 2);
    let scoped = index.search_ranked("equilibrium", None, Some("project/equilibrium"), 10, 0);
    assert_eq!(scoped.hits.len(), 1);
    let none = index.search_ranked("equilibrium", None, Some("project/equi"), 10, 0);
    assert!(none.hits.is_empty());

    seed(&store, "a/LONG", &[], "needle tail");
    let record = store.read_record(Path::new("a/LONG")).unwrap();
    index.insert(PathMeta::from_record("a/LONG", &record));
    let hits = index.search_ranked("needle", None, None, 1, 0).hits;
    assert_eq!(hits[0].meta.path, "a/LONG");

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
fn a_rare_word_beats_a_repeated_common_word() {
    let (store, dir) = temp_store();
    seed(&store, "a/ONE", &[], "common common common common deploy");
    seed(&store, "a/TWO", &[], "a note about the narwhal deploy");
    seed(&store, "a/THREE", &[], "common words");
    seed(&store, "a/FOUR", &[], "common words again");
    let index = index_of(&store);
    let results = index.search_ranked("common narwhal", None, None, 10, 0);
    assert_eq!(results.hits.len(), 4);
    assert_eq!(results.hits[0].meta.path, "a/TWO");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn other_forms_of_a_word_match() {
    let (store, dir) = temp_store();
    let cases = [
        ("a/ONE", "INVOICE", "invoices"),
        ("a/TWO", "categories", "category"),
        ("a/THREE", "NUM\u{c9}ROS", "numero"),
        ("a/FOUR", "nume\u{301}rique", "num\u{e9}rique"),
        ("a/FIVE", "configuration", "config"),
    ];
    for (path, content, _) in cases {
        seed(&store, path, &[], content);
    }
    let index = index_of(&store);
    for (path, _, query) in cases {
        let hits = index.search_ranked(query, None, None, 10, 0).hits;
        let paths: Vec<&str> = hits.iter().map(|hit| hit.meta.path.as_str()).collect();
        assert_eq!(paths, [path], "{query}");
    }
    let too_short = index.search_ranked("cat", None, None, 10, 0);
    assert!(too_short.hits.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn matching_lines_stay_in_the_limit() {
    let term = |text: &str, weight| QueryTerm {
        words: vec![text.to_string()],
        weight,
    };
    let terms = [term("alpha", 1.0), term("beta", 2.0)];
    let content = "alpha first\nbeta second\nother words\nalpha beta third";
    assert_eq!(
        matching_lines(content, &terms, 30),
        "beta second\nalpha beta third"
    );

    let needle = [term("needle", 1.0)];
    let long = format!("{}needle{}", "x ".repeat(300), " y".repeat(200));
    let cut = matching_lines(&long, &needle, 160);
    assert!(cut.contains("needle") && cut.len() <= 160, "{cut}");
    let accents = "\u{e9}".repeat(100);
    let long = format!("{accents} needle {accents}");
    for limit in 20..40 {
        let cut = matching_lines(&long, &needle, limit);
        assert!(cut.contains("needle") && cut.len() <= limit, "{limit}");
    }

    assert_eq!(matching_lines(content, &needle, 160), "alpha first");
    assert_eq!(matching_lines(content, &needle, 5), "alpha");
    assert_eq!(matching_lines("", &needle, 160), "");
}

#[test]
fn records_of_a_nested_store_are_left_out() {
    let (store, dir) = temp_store();
    let nested = MemoryStore::open(dir.join("app")).unwrap();
    seed(&nested, "project/x/NOTE", &[], "narwhal");
    seed(&store, "a/ONE", &[], "own record");
    let index = index_of(&store);
    assert_eq!(index.len(), 1);
    let results = index.search_ranked("narwhal", None, None, 10, 0);
    assert!(results.hits.is_empty());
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
        hits.into_iter().map(|hit| hit.meta.path.clone()).collect()
    };
    assert!(paths("first").is_empty());
    assert_eq!(paths("third"), ["a/ONE"]);
    assert_eq!(paths("second"), ["a/TWO"]);
    assert_eq!((index.len(), index.records.len()), (2, 2));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn snapshot_loads_for_its_generation_and_later_ones() {
    let (store, dir) = temp_store();
    seed(&store, "a/RECORD", &["tag"], "SEARCHABLE\nBODY \u{e9}");
    seed(&store, "a/SECOND", &[], "");
    save_snapshot(&dir, 42, &index_of(&store)).unwrap();
    let (_, loaded) = load_snapshot(&dir, 42).unwrap();
    assert!(loaded.records().eq(index_of(&store).records()));
    assert_eq!(
        loaded.search_ranked("body", None, None, 10, 0).hits.len(),
        1
    );
    assert!(load_snapshot(&dir, 4).is_none());
    assert_eq!(load_snapshot(&dir, 43).unwrap().0, 42);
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
fn a_foreign_change_is_caught_up_and_a_gap_forces_a_rebuild() {
    let (store, dir) = temp_store();
    let policy = PathPolicy::new(store.root());
    let mut warm = SearchCache::default();
    seed(&store, "a/ONE", &[], "first");
    assert_eq!(warm.fresh(&store, &policy).unwrap().1, "rebuilt");
    let base = || std::fs::read(dir.join("internal/search/SEARCH_INDEX")).unwrap();
    let base_before = base();

    seed(&store, "a/TWO", &[], "second");
    store
        .move_record(Path::new("a/ONE"), Path::new("b/ONE"), None)
        .unwrap();
    for (cache, expected) in [
        (&mut warm, "memory"),
        (&mut SearchCache::default(), "persisted"),
    ] {
        let (index, source, _) = cache.fresh(&store, &policy).unwrap();
        assert_eq!(source, expected);
        assert!(index.records().eq(index_of(&store).records()));
    }
    assert!(base() == base_before, "the saved index stays as it is");

    // A program before 0.3 moves the generation without a log entry.
    store.bump_generation().unwrap();
    seed(&store, "a/THREE", &[], "third");
    let (index, source, _) = warm.fresh(&store, &policy).unwrap();
    assert_eq!((source, index.len()), ("rebuilt", 3));
    assert!(base() != base_before);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn typing_errors_other_names_and_phrases() {
    let (store, dir) = temp_store();
    let records = [
        ("a/ONE", "deploy on kubernetes"),
        ("a/TWO", "refused a connection"),
        ("a/THREE", "connection refused\nby redis"),
        ("a/FOUR", "port 18080"),
        ("a/FIVE", "continuous\nintegration"),
        (
            "knowledge/synonym/GENERAL",
            "k8s = kubernetes\nci = continuous integration",
        ),
    ];
    for (path, content) in records {
        seed(&store, path, &[], content);
    }
    let index = index_of(&store);
    let cases: [(&str, &[&str], &[&str]); 12] = [
        ("kuberntes", &["a/ONE"], &["kubernte -> kubernete"]),
        ("k8s", &["a/ONE"], &[]),
        ("ci", &["a/FIVE"], &[]),
        ("\"connection refused\"", &["a/THREE"], &[]),
        ("connection refused", &["a/THREE", "a/TWO"], &[]),
        ("\"connection refused\" kubernetes", &["a/THREE"], &[]),
        ("\"connecton refused\"", &[], &[]),
        ("18081", &[], &[]),
        ("\"connection", &["a/THREE", "a/TWO"], &[]),
        // Two swapped letters are one error. Two errors need a word of 9 letters.
        ("kubenretes", &["a/ONE"], &["kubenrete -> kubernete"]),
        ("rdeiss", &[], &[]),
        // A wrong first letter is not corrected.
        ("cubernetes", &[], &[]),
    ];
    for (query, expected, corrected) in cases {
        let results = index.search_ranked(query, None, None, 10, 0);
        let mut paths: Vec<&str> = results.hits.iter().map(|h| h.meta.path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(paths, expected, "{query}");
        assert_eq!(results.corrected, corrected, "{query}");
    }
    let own = index.search_ranked("k8s", None, Some(SYNONYM_FOLDER), 10, 0);
    assert_eq!(own.hits.len(), 1);
    std::fs::remove_dir_all(&dir).ok();
}
