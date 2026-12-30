use super::editing::{ContentEdit, RecordEdit};
use super::*;

pub(crate) fn temp_store() -> (MemoryStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_persistent_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = MemoryStore::open(&dir).unwrap();
    (store, dir)
}

pub(super) fn replace_with(text: &str) -> RecordEdit<'_> {
    RecordEdit {
        content: ContentEdit::Replace(text),
        ..RecordEdit::default()
    }
}

#[test]
fn writes_and_reads_a_record() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "blockchain/security/audit/REENTRANCY".to_string(),
        "agent:pi".to_string(),
        "SUMMARY".to_string(),
        vec!["security".to_string()],
        "CONTENT BODY".to_string(),
    );
    let rel = Path::new("blockchain/security/audit/REENTRANCY");
    store.write_record_atomic(rel, &record).unwrap();
    let read_back = store.read_record(rel).unwrap();
    assert_eq!(read_back, record);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn rejects_invalid_namespace() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "Bad/PATH".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "C".to_string(),
    );
    let rel = Path::new("Bad/PATH");
    let result = store.write_record_atomic(rel, &record);
    assert!(matches!(result, Err(StoreError::Path(_))));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn detects_revision_conflict() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "V1".to_string(),
    );
    let rel = Path::new("a/RECORD");
    store.write_record_atomic(rel, &record).unwrap();

    let result = store.edit_record(rel, 99, replace_with("V2"), "agent:pi");
    assert!(matches!(
        result,
        Err(StoreError::RevisionConflict {
            expected: 99,
            actual: 1
        })
    ));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn expected_revision_write_bumps_revision() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "V1".to_string(),
    );
    let rel = Path::new("a/RECORD");
    store.write_record_atomic(rel, &record).unwrap();

    let updated = store
        .edit_record(rel, 1, replace_with("V2"), "agent:pi")
        .unwrap()
        .record;
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.content, "V2");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn expected_revision_write_replaces_tags_when_supplied() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec!["existing_tag".to_string()],
        "V1".to_string(),
    );
    let rel = Path::new("a/RECORD");
    store.write_record_atomic(rel, &record).unwrap();

    let updated = store
        .edit_record(
            rel,
            1,
            RecordEdit {
                tags: Some("TODO_ITEM".to_string()),
                ..replace_with("V2")
            },
            "agent:pi",
        )
        .unwrap()
        .record;
    assert_eq!(updated.tags, vec!["todo_item".to_string()]);
    assert_eq!(store.read_record(rel).unwrap().tags, updated.tags);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn expected_revision_write_without_tags_preserves_existing_tags() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec!["existing_tag".to_string()],
        "V1".to_string(),
    );
    let rel = Path::new("a/RECORD");
    store.write_record_atomic(rel, &record).unwrap();

    let updated = store
        .edit_record(rel, 1, replace_with("V2"), "agent:pi")
        .unwrap()
        .record;
    assert_eq!(updated.tags, vec!["existing_tag".to_string()]);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn trash_then_restore_round_trips_the_record() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "blockchain/security/audit/REENTRANCY".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    let rel = Path::new("blockchain/security/audit/REENTRANCY");
    store.write_record_atomic(rel, &record).unwrap();

    let trashed = store.trash_record(rel).unwrap();
    assert_eq!(
        trashed,
        Path::new("trash/blockchain/security/audit/REENTRANCY")
    );
    assert!(store.read_record(rel).is_err());
    assert!(store.read_record(&trashed).is_ok());

    store.restore_record(rel).unwrap();
    assert!(store.read_record(rel).is_ok());
    assert!(store.read_record(&trashed).is_err());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn trash_missing_record_fails_with_not_found() {
    let (store, dir) = temp_store();
    let result = store.trash_record(Path::new("a/MISSING"));
    assert!(matches!(result, Err(StoreError::NotFound(_))));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn purge_removes_a_trashed_record_permanently() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "C".to_string(),
    );
    let rel = Path::new("a/RECORD");
    store.write_record_atomic(rel, &record).unwrap();
    let trashed = store.trash_record(rel).unwrap();

    store.purge_record(&trashed).unwrap();
    assert!(store.read_record(&trashed).is_err());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn purge_rejects_paths_outside_trash() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "C".to_string(),
    );
    let rel = Path::new("a/RECORD");
    store.write_record_atomic(rel, &record).unwrap();

    let result = store.purge_record(rel);
    assert!(matches!(result, Err(StoreError::PurgeRequiresTrash(_))));
    assert!(store.read_record(rel).is_ok());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn writes_enforce_0700_directories_and_0600_files() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "blockchain/security/audit/REENTRANCY".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    let rel = Path::new("blockchain/security/audit/REENTRANCY");
    store.write_record_atomic(rel, &record).unwrap();

    let root_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(root_mode, 0o700);

    let namespace_dir = dir.join("blockchain/security/audit");
    let dir_mode = fs::metadata(&namespace_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);

    let file_path = namespace_dir.join("REENTRANCY");
    let file_mode = fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn harden_all_permissions_retroactively_fixes_predating_directories_and_files() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/b/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    let rel = Path::new("a/b/RECORD");
    store.write_record_atomic(rel, &record).unwrap();

    let loose_dir = dir.join("a/b");
    let loose_file = loose_dir.join("RECORD");
    fs::set_permissions(&loose_dir, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&loose_file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

    let (dirs_fixed, files_fixed) = store.harden_all_permissions().unwrap();
    assert!(dirs_fixed >= 2, "expected root + a/b to be fixed");
    assert_eq!(files_fixed, 1);

    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&loose_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&loose_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let (dirs_fixed_again, files_fixed_again) = store.harden_all_permissions().unwrap();
    assert_eq!(dirs_fixed_again, 0);
    assert_eq!(files_fixed_again, 0);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn harden_all_permissions_skips_top_level_unit_directory() {
    let (store, dir) = temp_store();
    let unit_dir = dir.join("unit/bin");
    fs::create_dir_all(&unit_dir).unwrap();
    let executable = unit_dir.join("SOME_BINARY");
    fs::write(&executable, b"not a real binary").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

    let (_dirs_fixed, files_fixed) = store.harden_all_permissions().unwrap();
    assert_eq!(files_fixed, 0);
    assert_eq!(
        fs::metadata(&executable).unwrap().permissions().mode() & 0o777,
        0o700,
        "unit/ executables must retain their execute bit"
    );

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn move_record_rejects_existing_destination() {
    let (store, dir) = temp_store();
    for rel in ["a/ONE", "a/TWO"] {
        let record = MemoryRecord::new(
            rel.to_string(),
            "agent:pi".to_string(),
            "S".to_string(),
            vec![],
            "C".to_string(),
        );
        store.write_record_atomic(Path::new(rel), &record).unwrap();
    }
    let result = store.move_record(Path::new("a/ONE"), Path::new("a/TWO"), None);
    assert!(matches!(result, Err(StoreError::AlreadyExists(_))));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn write_record_atomic_rejects_oversized_content_outside_trash() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "x".repeat(2004),
    );
    let rel = Path::new("a/RECORD");
    let result = store.write_record_atomic(rel, &record);
    assert!(matches!(
        result,
        Err(StoreError::RecordTooLarge { tokens: 501 })
    ));
    assert!(result
        .unwrap_err()
        .to_string()
        .starts_with("RECORD_TOO_LARGE:"));
    assert!(!dir.join("a/RECORD").exists());

    let mut trashed = record.clone();
    trashed.path = "trash/a/RECORD".to_string();
    store
        .write_record_atomic(Path::new("trash/a/RECORD"), &trashed)
        .unwrap();
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn task_update_requires_fields_and_rejects_memory_status() {
    let (store, dir) = temp_store();
    let rel = Path::new("a/RECORD");
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "V1".to_string(),
    );
    store.write_record_atomic(rel, &record).unwrap();
    let missing = store.edit_record(
        rel,
        1,
        RecordEdit {
            task: Some(("task".to_string(), Some("open".to_string()), None)),
            ..replace_with("V2")
        },
        "agent:pi",
    );
    assert!(matches!(missing, Err(StoreError::InvalidTask(_))));
    let not_task = store.edit_record(
        rel,
        1,
        RecordEdit {
            task: Some((String::new(), Some("done".to_string()), None)),
            ..replace_with("V2")
        },
        "agent:pi",
    );
    assert!(not_task.unwrap_err().to_string().starts_with("NOT_A_TASK"));
    let task = store
        .edit_record(
            rel,
            1,
            RecordEdit {
                task: Some((
                    "task".to_string(),
                    Some("Open".to_string()),
                    Some("2026-11-01".to_string()),
                )),
                ..replace_with("V2")
            },
            "agent:pi",
        )
        .unwrap()
        .record;
    assert_eq!(task.status.as_deref(), Some("open"));
    let reread = store.read_record(rel).unwrap();
    assert_eq!(reread.record_type, "TASK");
    assert_eq!(reread.date.as_deref(), Some("2026-11-01"));
    let done = store
        .edit_record(
            rel,
            2,
            RecordEdit {
                task: Some((String::new(), Some("done".to_string()), None)),
                ..replace_with("V3")
            },
            "agent:pi",
        )
        .unwrap()
        .record;
    assert_eq!(done.status.as_deref(), Some("done"));
    assert_eq!(done.date.as_deref(), Some("2026-11-01"));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn read_touch_persists_last_read_after_store_reopen() {
    let (store, dir) = temp_store();
    let rel = Path::new("a/RECORD");
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:test".to_string(),
        "SUMMARY".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    store.write_record_atomic(rel, &record).unwrap();

    let touched = store
        .read_record_with_touch(rel, "agent:reader", Some(record.revision))
        .unwrap();
    assert!(touched.last_read.is_some());
    assert_eq!(touched.last_read_by, "agent:reader");
    let raw = fs::read_to_string(dir.join(rel)).unwrap();
    assert!(raw.contains("LAST_READ_BY=agent:reader\n"));
    assert!(raw.contains("LAST_READ="));
    assert!(!raw.contains("TXN_"));

    let reopened = MemoryStore::open(&dir).unwrap();
    let persisted = reopened.read_record(rel).unwrap();
    assert_eq!(persisted.last_read, touched.last_read);
    assert_eq!(persisted.last_read_by, "agent:reader");
    let mtime = fs::metadata(dir.join(rel)).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let again = store
        .read_record_with_touch(rel, "agent:other", Some(record.revision))
        .unwrap();
    assert_eq!(again.last_read_by, "agent:reader");
    assert_eq!(
        fs::metadata(dir.join(rel)).unwrap().modified().unwrap(),
        mtime
    );
    assert_eq!(fs::read_to_string(dir.join(rel)).unwrap(), raw);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn read_touch_preserves_revision_and_rejects_stale_expected_revision() {
    let (store, dir) = temp_store();
    let rel = Path::new("a/RECORD");
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:test".to_string(),
        "SUMMARY".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    store.write_record_atomic(rel, &record).unwrap();

    let touched = store
        .read_record_with_touch(rel, "agent:reader", Some(record.revision))
        .unwrap();
    assert_eq!(touched.revision, record.revision);
    let conflict = store.read_record_with_touch(rel, "agent:reader", Some(record.revision + 1));
    assert!(matches!(
        conflict,
        Err(StoreError::RevisionConflict {
            expected,
            actual
        }) if expected == record.revision + 1 && actual == record.revision
    ));
    assert_eq!(store.read_record(rel).unwrap().revision, record.revision);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn read_touch_does_not_advance_search_generation() {
    let (store, dir) = temp_store();
    let rel = Path::new("a/RECORD");
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:test".to_string(),
        "SUMMARY".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    store.write_record_atomic(rel, &record).unwrap();
    let generation = store.search_generation().unwrap();

    store
        .read_record_with_touch(rel, "agent:reader", Some(record.revision))
        .unwrap();
    assert_eq!(store.search_generation().unwrap(), generation);
    assert_eq!(store.search_dirty_token_count().unwrap(), 0);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn write_record_atomic_rejects_em_dash_content() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "ALPHA \u{2014} BETA".to_string(),
    );
    let rel = Path::new("a/RECORD");
    let result = store.write_record_atomic(rel, &record);
    assert!(matches!(
        result,
        Err(StoreError::Validation(ref e)) if e.rule_id == crate::validation::RULE_EM_DASH_BANNED
    ));
    assert!(!dir.join("a/RECORD").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn failed_revisioned_write_does_not_change_last_write_or_revision() {
    let (store, dir) = temp_store();
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:pi".to_string(),
        "S".to_string(),
        vec![],
        "V1".to_string(),
    );
    let rel = Path::new("a/RECORD");
    store.write_record_atomic(rel, &record).unwrap();
    let before = store.read_record(rel).unwrap();

    let result = store.edit_record(rel, 1, replace_with(&"x".repeat(2004)), "agent:pi");
    assert!(matches!(result, Err(StoreError::RecordTooLarge { .. })));

    let after = store.read_record(rel).unwrap();
    assert_eq!(after.last_write, before.last_write);
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.content, before.content);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn record_can_be_read_while_its_lock_is_held() {
    let (store, dir) = temp_store();
    let rel = Path::new("a/RECORD");
    let record = MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:test".to_string(),
        "SUMMARY".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    store.write_record_atomic(rel, &record).unwrap();
    let _held = super::locks::RecordLock::acquire(&store, "a/RECORD").unwrap();
    let read = store
        .read_record_with_touch(rel, "agent:reader", Some(record.revision))
        .unwrap();
    assert_eq!(read.content, "CONTENT");
    assert_eq!(read.revision, record.revision);
    assert!(read.last_read.is_none());
    fs::remove_dir_all(&dir).ok();
}
