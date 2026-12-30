//! `SEARCH_CHANGE`: what each step of the search generation changed. A search applies it in place of a new index.
use super::atomic_write_derived;
use super::files::FILE_MODE;
use crate::record::{content_hash, MemoryRecord};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::ops::Range;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const FILE_NAME: &str = "SEARCH_CHANGE";
const HASH_CHARS: usize = 16;

/// One change of a record that the search can see.
pub(super) enum Change<'a> {
    Put(&'a MemoryRecord),
    Cut(&'a Path),
}

/// A change as another process reads it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoggedChange {
    Put(Box<MemoryRecord>),
    Cut(String),
}

fn body_hash(to: u64, body: &str) -> String {
    let mut hash = content_hash(&format!("{to}\t{body}"));
    hash.truncate(HASH_CHARS);
    hash
}

/// Adds the step from generation `to - 1` to `to`. Call it with the generation lock held.
/// Not synced: a lost entry is a gap, and a gap makes the next search read all records.
pub(super) fn append(dir: &Path, to: u64, changes: &[Change]) -> io::Result<()> {
    let mut body = String::new();
    for change in changes {
        match change {
            Change::Put(record) => {
                let raw = record.serialize();
                body.push_str(&format!("PUT\t{}\n{raw}\n", raw.len()));
            }
            Change::Cut(path) => body.push_str(&format!("CUT\t{}\n", path.display())),
        }
    }
    let hash = body_hash(to, &body);
    let entry = format!("CHANGE\t{to}\t{}\t{hash}\n{body}\n", body.len());
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(FILE_MODE)
        .open(dir.join(FILE_NAME))?
        .write_all(entry.as_bytes())
}

/// Empties the log. Call it with the generation lock held, after the saved index holds all entries.
pub(crate) fn clear(dir: &Path) -> io::Result<()> {
    atomic_write_derived(dir, FILE_NAME, b"")
}

struct Entry {
    to: u64,
    hash: Range<usize>,
    body: Range<usize>,
}

/// The log as it was at one moment.
pub(crate) struct ChangeLog {
    raw: Vec<u8>,
    entries: Vec<Entry>,
}

impl ChangeLog {
    /// A missing file is an empty log. The first damaged entry ends the log.
    pub(crate) fn read(dir: &Path) -> Self {
        let raw = fs::read(dir.join(FILE_NAME)).unwrap_or_default();
        let mut entries = Vec::new();
        let mut start = 0;
        while let Some(entry) = parse_entry(&raw, start) {
            start = entry.body.end + 1;
            entries.push(entry);
        }
        ChangeLog { raw, entries }
    }

    /// Size of the file in bytes.
    pub(crate) fn len(&self) -> usize {
        self.raw.len()
    }

    /// All changes that lead from generation `after` to `up_to`. `None` when a step is missing,
    /// damaged, or present in two versions.
    pub(crate) fn changes(&self, after: u64, up_to: u64) -> Option<Vec<LoggedChange>> {
        let step_count = up_to.checked_sub(after)?;
        let mut steps: BTreeMap<u64, &str> = BTreeMap::new();
        for entry in &self.entries {
            if entry.to <= after || entry.to > up_to {
                continue;
            }
            let body = std::str::from_utf8(&self.raw[entry.body.clone()]).ok()?;
            if body_hash(entry.to, body).as_bytes() != &self.raw[entry.hash.clone()] {
                return None;
            }
            if steps
                .insert(entry.to, body)
                .is_some_and(|other| other != body)
            {
                return None;
            }
        }
        if steps.len() as u64 != step_count {
            return None;
        }
        let mut changes = Vec::new();
        for body in steps.into_values() {
            parse_body(body, &mut changes)?;
        }
        Some(changes)
    }
}

fn parse_entry(raw: &[u8], start: usize) -> Option<Entry> {
    let rest = raw.get(start..)?;
    let head_len = rest.iter().position(|byte| *byte == b'\n')?;
    let head = std::str::from_utf8(&rest[..head_len]).ok()?;
    let mut fields = head.strip_prefix("CHANGE\t")?.split('\t');
    let to = fields.next()?.parse().ok()?;
    let body_len: usize = fields.next()?.parse().ok()?;
    let hash = fields.next()?;
    if hash.len() != HASH_CHARS || fields.next().is_some() {
        return None;
    }
    let body_start = start + head_len + 1;
    let body_end = body_start.checked_add(body_len)?;
    (raw.get(body_end) == Some(&b'\n')).then_some(Entry {
        to,
        hash: body_start - 1 - HASH_CHARS..body_start - 1,
        body: body_start..body_end,
    })
}

fn parse_body(mut body: &str, changes: &mut Vec<LoggedChange>) -> Option<()> {
    while !body.is_empty() {
        let (head, rest) = body.split_once('\n')?;
        if let Some(path) = head.strip_prefix("CUT\t") {
            changes.push(LoggedChange::Cut(path.to_string()));
            body = rest;
            continue;
        }
        let len: usize = head.strip_prefix("PUT\t")?.parse().ok()?;
        changes.push(LoggedChange::Put(Box::new(
            MemoryRecord::parse(rest.get(..len)?).ok()?,
        )));
        body = rest[len..].strip_prefix('\n')?;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistent::tests::temp_store;

    #[test]
    fn only_a_complete_chain_of_sound_entries_is_used() {
        let (_, dir) = temp_store();
        let record = MemoryRecord::new(
            "a/ONE".to_string(),
            "agent:test".to_string(),
            "S".to_string(),
            vec![],
            "CONTENT_BEGIN\nCHANGE\t9\nCaf\u{e9}".to_string(),
        );
        let gone = Path::new("a/OLD");
        append(&dir, 4, &[Change::Cut(gone), Change::Put(&record)]).unwrap();
        append(&dir, 5, &[]).unwrap();
        let expected = vec![
            LoggedChange::Cut("a/OLD".to_string()),
            LoggedChange::Put(Box::new(record.clone())),
        ];
        let log = ChangeLog::read(&dir);
        assert_eq!(log.changes(3, 5), Some(expected));
        assert_eq!(log.changes(4, 5), Some(vec![]));
        assert_eq!(log.changes(2, 5), None, "step 3 is missing");
        assert_eq!(log.changes(3, 6), None, "step 6 is missing");

        append(&dir, 5, &[]).unwrap();
        assert!(ChangeLog::read(&dir).changes(3, 5).is_some(), "equal twins");
        append(&dir, 5, &[Change::Cut(gone)]).unwrap();
        assert_eq!(ChangeLog::read(&dir).changes(3, 5), None, "unequal twins");

        clear(&dir).unwrap();
        append(&dir, 6, &[Change::Put(&record)]).unwrap();
        let raw = fs::read(dir.join(FILE_NAME)).unwrap();
        fs::write(dir.join(FILE_NAME), &raw[..raw.len() - 10]).unwrap();
        append(&dir, 7, &[Change::Put(&record)]).unwrap();
        assert_eq!(ChangeLog::read(&dir).changes(5, 6), None, "cut entry");
        assert_eq!(ChangeLog::read(&dir).changes(5, 7), None);
        fs::remove_dir_all(&dir).ok();
    }
}
