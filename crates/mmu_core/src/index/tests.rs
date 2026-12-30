use super::*;
use crate::record::MemoryRecord;

fn temp_store() -> (MemoryStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_index_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = MemoryStore::open(&dir).unwrap();
    (store, dir)
}

#[test]
fn incremental_update_matches_regeneration() {
    let (store, dir) = temp_store();
    let write = |path: &str, content: &str| {
        let record = MemoryRecord::new(
            path.to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec!["t".to_string()],
            content.to_string(),
        );
        store.write_record_atomic(Path::new(path), &record).unwrap();
        update_index_for_record(&store, Path::new(path)).unwrap();
    };
    write("a/b/ONE", "1");
    write("a/b/TWO", "22");
    write("a/c/THREE", "333");
    write("a/b/ONE", "4444");
    store
        .move_record(Path::new("a/b/TWO"), Path::new("a/c/TWO"))
        .unwrap();
    update_index_for_record(&store, Path::new("a/b/TWO")).unwrap();
    update_index_for_record(&store, Path::new("a/c/TWO")).unwrap();
    store.trash_record(Path::new("a/c/THREE")).unwrap();
    update_index_for_record(&store, Path::new("a/c/THREE")).unwrap();
    for rel in ["a/b", "a/c", "a", ""] {
        let on_disk = std::fs::read_to_string(dir.join(rel).join(INDEX_FILE_NAME)).unwrap();
        let regenerated = regenerate_index(&store, Path::new(rel)).unwrap();
        assert_eq!(
            on_disk,
            regenerated.serialize(),
            "INDEX mismatch at '{rel}'"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn index_round_trips_through_serialize_and_parse() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "blockchain/security/audit/REENTRANCY".to_string(),
        "agent:pi".to_string(),
        "REENTRANCY NOTES".to_string(),
        vec!["security".to_string()],
        "CONTENT".to_string(),
    );
    store
        .write_record_atomic(Path::new("blockchain/security/audit/REENTRANCY"), &record)
        .unwrap();

    let index = regenerate_index(&store, Path::new("blockchain/security/audit")).unwrap();
    let serialized = index.serialize();
    let parsed = IndexFile::parse(&serialized).unwrap();
    assert_eq!(parsed, index);
    assert_eq!(index.direct_memory_count, 1);
    assert_eq!(index.entries[0].name, "REENTRANCY");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn entries_are_sorted_bytewise_by_name() {
    let (store, dir) = temp_store();
    for name in ["ZEBRA", "ALPHA", "MID"] {
        let record = MemoryRecord::new(
            format!("namespace/{name}"),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "C".to_string(),
        );
        store
            .write_record_atomic(Path::new(&format!("namespace/{name}")), &record)
            .unwrap();
    }
    let index = regenerate_index(&store, Path::new("namespace")).unwrap();
    let names: Vec<&str> = index.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["ALPHA", "MID", "ZEBRA"]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ancestor_aggregates_update_without_full_rescan() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/b/c/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "HELLO WORLD".to_string(),
    );
    store
        .write_record_atomic(Path::new("a/b/c/RECORD"), &record)
        .unwrap();

    update_index_and_ancestors(&store, Path::new("a/b/c")).unwrap();

    let root_index = regenerate_index(&store, Path::new("")).unwrap();
    assert_eq!(root_index.recursive_memory_count, 1);
    assert_eq!(root_index.recursive_bytes, "HELLO WORLD".len() as u64);

    let a_index = read_index_file(&store.resolve_dir(Path::new("a")).unwrap()).unwrap();
    assert_eq!(a_index.recursive_memory_count, 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn root_aggregates_exclude_operational_namespaces() {
    let (store, dir) = temp_store();
    for path in ["development/ACTIVE", "trash/backup/OLD"] {
        let record = MemoryRecord::new(
            path.to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "HELLO".to_string(),
        );
        store.write_record_atomic(Path::new(path), &record).unwrap();
        update_index_and_ancestors(&store, Path::new(path).parent().unwrap()).unwrap();
    }

    let root_index = regenerate_index(&store, Path::new("")).unwrap();
    assert_eq!(root_index.recursive_memory_count, 1);
    assert_eq!(root_index.recursive_bytes, 5);
    assert_eq!(
        root_index
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["development"]
    );
    std::fs::remove_dir_all(&dir).ok();
}
