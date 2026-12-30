//! Creates and changes one record under its lock: revision check, new text, tags, task, journal.
use super::journal::{append_journal_entry, JournalEntry};
use super::locks::RecordLock;
use super::{apply_task_update, check_record_size, MemoryStore, StoreError, TaskUpdate};
use crate::record::{normalize_tags, MemoryRecord};
use crate::validation::{normalize_record_input, NormalizedRecordInput};
use std::borrow::Cow;
use std::path::Path;

/// What happens to the text of a record.
#[derive(Debug, Default)]
pub enum ContentEdit<'a> {
    #[default]
    Keep,
    Replace(&'a str),
    Append(&'a str),
    /// Replaces `old`, which must occur exactly once.
    Exchange {
        old: &'a str,
        new: &'a str,
    },
}

/// One change of a record. Everything that is `None` stays.
#[derive(Debug, Default)]
pub struct RecordEdit<'a> {
    pub content: ContentEdit<'a>,
    pub summary: Option<&'a str>,
    /// Comma-separated.
    pub tags: Option<String>,
    pub task: Option<TaskUpdate>,
}

#[derive(Debug)]
pub struct EditedRecord {
    pub record: MemoryRecord,
    pub normalized: NormalizedRecordInput,
}

/// The start of the text hash, as the journal shows it.
fn first_hash_chars(record: &MemoryRecord) -> String {
    record.content_sha256.chars().take(12).collect()
}

fn edited_content<'a>(
    content: &'a str,
    edit: &ContentEdit<'a>,
) -> Result<Cow<'a, str>, StoreError> {
    match edit {
        ContentEdit::Keep => Ok(Cow::Borrowed(content)),
        ContentEdit::Replace(text) => Ok(Cow::Borrowed(text)),
        ContentEdit::Append(text) => Ok(Cow::Owned(format!("{content}{text}"))),
        ContentEdit::Exchange { old, new } => {
            let count = if old.is_empty() {
                0
            } else {
                content.matches(old).count()
            };
            match count {
                0 => Err(StoreError::InvalidEdit(
                    "TEXT_NOT_FOUND: old_text is not in the record".to_string(),
                )),
                1 => Ok(Cow::Owned(content.replacen(old, new, 1))),
                _ => Err(StoreError::InvalidEdit(format!(
                    "TEXT_NOT_UNIQUE: old_text occurs {count} times, add the words around it"
                ))),
            }
        }
    }
}

impl MemoryStore {
    /// Changes a record when its revision is still `expected_revision`. The lock covers read, check and
    /// write, so two writers cannot both pass the check. The journal gets the result.
    pub fn edit_record(
        &self,
        rel: &Path,
        expected_revision: u32,
        edit: RecordEdit<'_>,
        agent: &str,
    ) -> Result<EditedRecord, StoreError> {
        let path = rel.to_string_lossy();
        let guard = RecordLock::acquire(self, &path)?;
        let previous = self.read_record(rel)?;
        let journal = |new: Option<&MemoryRecord>, result: &str| {
            let entry = JournalEntry {
                operation: "WRITE".to_string(),
                agent: agent.to_string(),
                path: path.to_string(),
                old_revision: Some(previous.revision),
                old_hash_prefix: first_hash_chars(&previous),
                new_revision: new.map(|record| record.revision),
                new_hash_prefix: new.map(first_hash_chars).unwrap_or_default(),
                result: result.to_string(),
            };
            let _ = append_journal_entry(self, &entry);
        };
        if previous.revision != expected_revision {
            journal(None, "REVISION_CONFLICT");
            return Err(StoreError::RevisionConflict {
                expected: expected_revision,
                actual: previous.revision,
            });
        }

        let content = edited_content(&previous.content, &edit.content)?;
        check_record_size(rel, &content)?;
        let summary = edit.summary.unwrap_or(&previous.summary);
        let normalized = normalize_record_input(&path, summary, &content).map_err(Box::new)?;
        let mut record = previous.clone();
        if edit.summary.is_some() {
            record.summary = normalized.summary.clone();
        }
        if let Some(raw_tags) = edit.tags {
            record.tags = normalize_tags(&raw_tags);
        }
        if let Some(task) = edit.task {
            apply_task_update(&mut record, task)?;
        }
        record.apply_write(normalized.content.clone(), agent);
        self.replace_record(rel, &record, Some(&previous), Some(&guard))?;
        journal(Some(&record), "OK");
        Ok(EditedRecord { record, normalized })
    }

    /// Writes a new record. Of two agents that create the same path, one gets an error.
    pub fn create_record(&self, rel: &Path, record: &MemoryRecord) -> Result<(), StoreError> {
        let path = rel.to_string_lossy();
        let full = self.record_path_for_read(rel)?;
        let guard = RecordLock::acquire(self, &path)?;
        if full.exists() {
            return Err(StoreError::AlreadyExists(path.to_string()));
        }
        self.replace_record(rel, record, None, Some(&guard))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistent::tests::{replace_with, temp_store};

    #[test]
    fn a_passage_must_occur_exactly_once() {
        let (store, dir) = temp_store();
        let rel = Path::new("a/RECORD");
        let record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:test".to_string(),
            "S".to_string(),
            vec![],
            "one two one".to_string(),
        );
        store.create_record(rel, &record).unwrap();
        let exchange = |revision, old, new| {
            let edit = RecordEdit {
                content: ContentEdit::Exchange { old, new },
                ..RecordEdit::default()
            };
            store.edit_record(rel, revision, edit, "agent:test")
        };
        let refusal = |old| exchange(1, old, "x").unwrap_err().to_string();
        assert!(refusal("three").starts_with("TEXT_NOT_FOUND"));
        assert!(refusal("").starts_with("TEXT_NOT_FOUND"));
        assert!(refusal("one").starts_with("TEXT_NOT_UNIQUE: old_text occurs 2 times"));
        assert_eq!(exchange(1, " two", "").unwrap().record.content, "one one");

        let edit = RecordEdit {
            content: ContentEdit::Append("!"),
            summary: Some("New"),
            ..RecordEdit::default()
        };
        let edited = store.edit_record(rel, 2, edit, "agent:test").unwrap();
        assert_eq!(edited.record.content, "one one!");
        assert_eq!(edited.record.summary, "New");
        assert_eq!(store.read_record(rel).unwrap(), edited.record);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_second_create_is_refused_and_changes_nothing() {
        let (store, dir) = temp_store();
        let rel = Path::new("a/RECORD");
        let record = |content: &str| {
            MemoryRecord::new(
                "a/RECORD".to_string(),
                "agent:test".to_string(),
                "S".to_string(),
                vec![],
                content.to_string(),
            )
        };
        store.create_record(rel, &record("first")).unwrap();
        let second = store.create_record(rel, &record("second"));
        assert!(matches!(second, Err(StoreError::AlreadyExists(_))));
        assert_eq!(store.read_record(rel).unwrap().content, "first");
        let edited = store.edit_record(rel, 1, replace_with("third"), "agent:test");
        assert_eq!(edited.unwrap().record.revision, 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
