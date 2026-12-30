use super::*;
use mmu_core::persistent::MemoryStore;
use std::fs;

fn temp_store() -> (MemoryStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_watcher_test_{}_{}",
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
fn debouncer_coalesces_same_path_events() {
    let mut debouncer = EventDebouncer::new(100);
    debouncer.push(FsEvent::Created(PathBuf::from("a/RECORD")));
    debouncer.push(FsEvent::Modified(PathBuf::from("a/RECORD")));
    assert!(debouncer.drain_ready().is_empty());
    std::thread::sleep(Duration::from_millis(150));
    let ready = debouncer.drain_ready();
    assert_eq!(ready.len(), 1);
}

#[test]
fn watcher_does_not_watch_reserved_dirs() {
    let (_store, dir) = temp_store();
    let unit_dir = dir.join("unit");
    fs::create_dir_all(&unit_dir).unwrap();
    let blockchain_dir = dir.join("blockchain");
    fs::create_dir_all(&blockchain_dir).unwrap();

    let policy = PathPolicy::new(&dir);
    assert!(!policy.should_watch(&unit_dir));
    assert!(!policy.should_watch(&unit_dir.join("bin")));
    assert!(policy.should_watch(&dir));
    assert!(policy.should_watch(&blockchain_dir));

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_moved_generation_is_one_change_of_the_root() {
    let (store, dir) = temp_store();
    let policy = PathPolicy::new(store.root());
    // Some build machines have no filesystem events.
    if let Ok(mut watcher) = MemoryWatcher::start(&store, policy) {
        assert_eq!(watcher.find_foreign_change(), None);
        store.bump_generation().unwrap();
        let change = FsEvent::Modified(store.root().to_path_buf());
        assert_eq!(watcher.find_foreign_change(), Some(change));
        assert_eq!(watcher.find_foreign_change(), None);
    }
    fs::remove_dir_all(&dir).ok();
}

// ── Reducer tests ───────────────────────────────────────────────

#[test]
fn reducer_artifact_paths_are_filtered() {
    assert!(is_artifact_path(Path::new("internal/search/INDEX")));
    assert!(is_artifact_path(Path::new("internal/activity/TUI.SOCK")));
    assert!(is_artifact_path(Path::new("trash/a/REC")));
    assert!(is_artifact_path(Path::new("unit/CORE")));
    assert!(is_artifact_path(Path::new("a/b/INDEX")));
    assert!(!is_artifact_path(Path::new("samples/tui/ORIENTATION")));
    assert!(!is_artifact_path(Path::new(
        "blockchain/security/audit/REENTRANCY"
    )));
}

#[test]
fn reducer_create_becomes_write() {
    let mut reducer = WatcherReducer::new(10);
    reducer.push(FsEvent::Created(PathBuf::from("a/REC")));
    std::thread::sleep(Duration::from_millis(50));
    let (events, dirty) = reducer.drain_reduced();
    assert!(dirty);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, ActivityEventType::Write);
    assert_eq!(events[0].path, "a/REC");
}

#[test]
fn reducer_create_then_modify_produces_write() {
    let mut reducer = WatcherReducer::new(10);
    // Push Create first, let debouncer expire, then push Modify.
    // This simulates separate batches so the reducer sees both events.
    reducer.push(FsEvent::Created(PathBuf::from("a/REC")));
    std::thread::sleep(Duration::from_millis(20));
    let (first, _) = reducer.drain_reduced();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].event_type, ActivityEventType::Write);

    reducer.push(FsEvent::Modified(PathBuf::from("a/REC")));
    std::thread::sleep(Duration::from_millis(20));
    let (second, _) = reducer.drain_reduced();
    assert_eq!(second.len(), 1);
    // After a create was seen, modify becomes Write
    assert_eq!(second[0].event_type, ActivityEventType::Write);
}

#[test]
fn reducer_modify_only_becomes_update() {
    let mut reducer = WatcherReducer::new(10);
    reducer.push(FsEvent::Modified(PathBuf::from("a/REC")));
    std::thread::sleep(Duration::from_millis(50));
    let (events, dirty) = reducer.drain_reduced();
    assert!(!dirty);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, ActivityEventType::Update);
}

#[test]
fn reducer_remove_becomes_delete() {
    let mut reducer = WatcherReducer::new(10);
    reducer.push(FsEvent::Removed(PathBuf::from("a/REC")));
    std::thread::sleep(Duration::from_millis(50));
    let (events, dirty) = reducer.drain_reduced();
    assert!(dirty);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, ActivityEventType::Delete);
}

#[test]
fn reducer_rename_produces_delete_and_write() {
    let mut reducer = WatcherReducer::new(10);
    reducer.push(FsEvent::Renamed(
        PathBuf::from("a/OLD"),
        PathBuf::from("b/NEW"),
    ));
    std::thread::sleep(Duration::from_millis(50));
    let (events, dirty) = reducer.drain_reduced();
    assert!(dirty);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event_type, ActivityEventType::Delete);
    assert_eq!(events[0].path, "a/OLD");
    assert_eq!(events[1].event_type, ActivityEventType::Write);
    assert_eq!(events[1].path, "b/NEW");
}

#[test]
fn reducer_index_files_and_artifact_paths_are_ignored() {
    let mut reducer = WatcherReducer::new(10);
    reducer.push(FsEvent::Modified(PathBuf::from("a/b/INDEX")));
    reducer.push(FsEvent::Created(PathBuf::from("internal/x")));
    reducer.push(FsEvent::Modified(PathBuf::from("trash/gone")));
    std::thread::sleep(Duration::from_millis(50));
    let (events, dirty) = reducer.drain_reduced();
    assert!(!dirty);
    assert!(events.is_empty());
}
