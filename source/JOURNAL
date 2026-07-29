use crate::persistent::MemoryStore;
use crate::record::now_rfc3339;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;

pub const JOURNAL_FILE_NAME: &str = "JOURNAL";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    pub operation: String,
    pub agent: String,
    pub path: String,
    pub old_revision: Option<u32>,
    pub old_hash_prefix: String,
    pub new_revision: Option<u32>,
    pub new_hash_prefix: String,
    pub result: String,
}

impl JournalEntry {
    fn serialize(&self, timestamp: &str) -> String {
        format!(
            "{timestamp}\t{operation}\t{agent}\t{path}\t{old_revision}\t{old_hash}\t{new_revision}\t{new_hash}\t{result}\n",
            timestamp = timestamp,
            operation = self.operation,
            agent = self.agent,
            path = self.path,
            old_revision = self
                .old_revision
                .map(|r| format!("{r:08}"))
                .unwrap_or_default(),
            old_hash = self.old_hash_prefix,
            new_revision = self
                .new_revision
                .map(|r| format!("{r:08}"))
                .unwrap_or_default(),
            new_hash = self.new_hash_prefix,
            result = self.result,
        )
    }
}

/// Appends one semantic audit line to the journal under
/// `internal/journal/JOURNAL`. Never journals full content, only the
/// timestamp/operation/agent/path/old-revision-and-hash/new-revision-and-hash/result
/// tuple. Each append opens the file in append mode and writes a single
/// line, which is atomic for writes at or under the platform's PIPE_BUF on
/// POSIX filesystems.
pub fn append_journal_entry(store: &MemoryStore, entry: &JournalEntry) -> std::io::Result<()> {
    let journal_dir = store.root().join("internal").join("journal");
    std::fs::create_dir_all(&journal_dir)?;
    let _ = std::fs::set_permissions(&journal_dir, std::fs::Permissions::from_mode(0o700));
    let journal_path = journal_dir.join(JOURNAL_FILE_NAME);

    let timestamp = now_rfc3339();
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&journal_path)?;
    let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    file.write_all(entry.serialize(&timestamp).as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// Reads and parses every entry in the journal, oldest first. Malformed
/// lines are skipped rather than causing the whole read to fail.
pub fn read_journal(store: &MemoryStore) -> std::io::Result<Vec<(String, JournalEntry)>> {
    let journal_path = store
        .root()
        .join("internal")
        .join("journal")
        .join(JOURNAL_FILE_NAME);
    let raw = match std::fs::read_to_string(&journal_path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };

    let mut out = Vec::new();
    for line in raw.lines() {
        let fields: Vec<&str> = line.splitn(9, '\t').collect();
        if fields.len() != 9 {
            continue;
        }
        let parse_rev = |s: &str| -> Option<u32> {
            if s.is_empty() {
                None
            } else {
                s.parse().ok()
            }
        };
        out.push((
            fields[0].to_string(),
            JournalEntry {
                operation: fields[1].to_string(),
                agent: fields[2].to_string(),
                path: fields[3].to_string(),
                old_revision: parse_rev(fields[4]),
                old_hash_prefix: fields[5].to_string(),
                new_revision: parse_rev(fields[6]),
                new_hash_prefix: fields[7].to_string(),
                result: fields[8].to_string(),
            },
        ));
    }
    Ok(out)
}

/// Returns only the journal entries for `path`, oldest first.
pub fn history_for_path(
    store: &MemoryStore,
    path: &str,
) -> std::io::Result<Vec<(String, JournalEntry)>> {
    Ok(read_journal(store)?
        .into_iter()
        .filter(|(_, e)| e.path == path)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_journal_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    fn sample_entry(path: &str) -> JournalEntry {
        JournalEntry {
            operation: "WRITE".to_string(),
            agent: "agent:test".to_string(),
            path: path.to_string(),
            old_revision: Some(1),
            old_hash_prefix: "abc123".to_string(),
            new_revision: Some(2),
            new_hash_prefix: "def456".to_string(),
            result: "OK".to_string(),
        }
    }

    #[test]
    fn append_then_read_round_trips_entries_in_order() {
        let (store, dir) = temp_store();
        append_journal_entry(&store, &sample_entry("a/RECORD")).unwrap();
        append_journal_entry(&store, &sample_entry("b/OTHER")).unwrap();

        let entries = read_journal(&store).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].1.path, "a/RECORD");
        assert_eq!(entries[1].1.path, "b/OTHER");
        assert_eq!(entries[0].1.new_revision, Some(2));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn journal_never_contains_full_content() {
        let (store, dir) = temp_store();
        let mut entry = sample_entry("a/RECORD");
        entry.old_hash_prefix = "0123456789ab".to_string();
        append_journal_entry(&store, &entry).unwrap();

        let raw = std::fs::read_to_string(
            store
                .root()
                .join("internal")
                .join("journal")
                .join("JOURNAL"),
        )
        .unwrap();
        assert!(!raw.contains("attacker"));
        assert!(!raw.to_lowercase().contains("content_begin"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_for_path_filters_to_matching_path_only() {
        let (store, dir) = temp_store();
        append_journal_entry(&store, &sample_entry("a/RECORD")).unwrap();
        append_journal_entry(&store, &sample_entry("b/OTHER")).unwrap();
        append_journal_entry(&store, &sample_entry("a/RECORD")).unwrap();

        let history = history_for_path(&store, "a/RECORD").unwrap();
        assert_eq!(history.len(), 2);
        assert!(history.iter().all(|(_, e)| e.path == "a/RECORD"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_journal_on_empty_store_returns_empty_vec() {
        let (store, dir) = temp_store();
        let entries = read_journal(&store).unwrap();
        assert!(entries.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
