use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

pub const HEADER_FIELDS: &[&str] = &[
    "LAST_READ",
    "LAST_WRITE",
    "REVISION",
    "TYPE",
    "PATH",
    "CREATED",
    "CREATED_BY",
    "LAST_READ_BY",
    "LAST_WRITE_BY",
    "SUMMARY",
    "TAGS",
    "CONTENT_SHA256",
    "CONTENT_BYTES",
    "TOKEN_ESTIMATE",
];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RecordError {
    #[error("missing required header field '{0}'")]
    MissingField(&'static str),
    #[error("header field '{0}' has invalid value '{1}'")]
    InvalidField(&'static str, String),
    #[error("record is missing CONTENT_BEGIN/CONTENT_END markers")]
    MalformedContentMarkers,
    #[error("record content hash mismatch")]
    HashMismatch,
    #[error("record content byte count mismatch")]
    ByteCountMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRecord {
    pub last_read: Option<String>,
    pub last_write: String,
    pub revision: u32,
    pub record_type: String,
    pub path: String,
    pub created: String,
    pub created_by: String,
    pub last_read_by: String,
    pub last_write_by: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub content_sha256: String,
    pub content_bytes: u64,
    pub token_estimate: u64,
    /// Task status (`open`, `done`, `cancelled`); only for TYPE=TASK.
    pub status: Option<String>,
    /// Task due or review date (YYYY-MM-DD); only for TYPE=TASK.
    pub date: Option<String>,
    pub content: String,
}

/// Hard per-record cap on `estimate_tokens(content)` outside trash.
pub const MAX_RECORD_TOKENS: u64 = 500;

/// Validates and normalizes task status/date values.
pub fn validate_task_fields(status: &str, date: &str) -> Result<(String, String), String> {
    const INVALID: &str = "INVALID_TASK: status must be open|done|cancelled and date YYYY-MM-DD";
    let status = status.trim().to_lowercase();
    if !matches!(status.as_str(), "open" | "done" | "cancelled") {
        return Err(INVALID.to_string());
    }
    let date = date.trim();
    parse_task_date(date).ok_or_else(|| INVALID.to_string())?;
    Ok((status, date.to_string()))
}

fn parse_task_date(date: &str) -> Option<time::Date> {
    let mut parts = date.splitn(3, '-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let month = time::Month::try_from(month.parse::<u8>().ok()?).ok()?;
    time::Date::from_calendar_date(year.parse().ok()?, month, day.parse().ok()?).ok()
}

/// Days after LAST_WRITE before a done/cancelled task expires.
pub const CLOSED_TASK_TTL_DAYS: i64 = 7;
/// Days past DATE before an open task expires.
pub const OPEN_TASK_GRACE_DAYS: i64 = 14;

/// Returns the expiry reason for a task at `now`, or None while it is live.
pub fn task_expiry_reason(
    status: &str,
    date: &str,
    last_write: &str,
    now: OffsetDateTime,
) -> Option<&'static str> {
    match status {
        "done" | "cancelled" => {
            let written = OffsetDateTime::parse(last_write, &Rfc3339).ok()?;
            (now - written > time::Duration::days(CLOSED_TASK_TTL_DAYS)).then_some("closed_expired")
        }
        "open" => {
            let due = parse_task_date(date)?;
            (now.date() > due + time::Duration::days(OPEN_TASK_GRACE_DAYS))
                .then_some("overdue_expired")
        }
        _ => None,
    }
}

/// True when `raw` is missing, unparsable, or an RFC3339 instant older than
/// `seconds`.
pub fn rfc3339_stale(raw: Option<&str>, seconds: i64) -> bool {
    raw.and_then(|value| OffsetDateTime::parse(value.trim(), &Rfc3339).ok())
        .is_none_or(|at| (OffsetDateTime::now_utc() - at).whole_seconds() >= seconds)
}

pub fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

pub fn content_hash(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Deterministic local token estimate: ceil(bytes / 4), a stable heuristic
/// independent of any model or tokenizer.
pub fn estimate_tokens(content: &str) -> u64 {
    let bytes = content.len() as u64;
    bytes.div_ceil(4)
}

pub fn normalize_tags(raw: &str) -> Vec<String> {
    let mut tags: Vec<String> = raw
        .split(',')
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

fn fixed_width_revision(revision: u32) -> String {
    format!("{revision:08}")
}

impl MemoryRecord {
    pub fn new(
        path: String,
        created_by: String,
        summary: String,
        tags: Vec<String>,
        content: String,
    ) -> Self {
        let timestamp = now_rfc3339();
        let content_bytes = content.len() as u64;
        let token_estimate = estimate_tokens(&content);
        let hash = content_hash(&content);
        MemoryRecord {
            last_read: None,
            last_write: timestamp.clone(),
            revision: 1,
            record_type: "MEMORY".to_string(),
            path,
            created: timestamp.clone(),
            created_by: created_by.clone(),
            last_read_by: "NONE".to_string(),
            last_write_by: created_by,
            summary,
            tags,
            content_sha256: hash,
            content_bytes,
            token_estimate,
            status: None,
            date: None,
            content,
        }
    }

    /// Records a read without mutating LAST_WRITE or REVISION.
    pub fn touch_read(&mut self, agent: &str) {
        self.last_read = Some(now_rfc3339());
        self.last_read_by = agent.to_string();
    }

    /// Applies a semantic content mutation: bumps REVISION, recomputes the
    /// hash/byte/token fields, and updates LAST_WRITE/LAST_WRITE_BY.
    pub fn apply_write(&mut self, new_content: String, agent: &str) {
        self.content = new_content;
        self.content_bytes = self.content.len() as u64;
        self.token_estimate = estimate_tokens(&self.content);
        self.content_sha256 = content_hash(&self.content);
        self.revision += 1;
        self.last_write = now_rfc3339();
        self.last_write_by = agent.to_string();
    }
    /// Applies a normalization repair to summary and content as one semantic
    /// mutation. Metadata identifying the record and its read history remains
    /// untouched; a single revision bump and write timestamp are applied only
    /// when either human-readable value changed.
    pub fn apply_normalization(&mut self, summary: String, content: String, agent: &str) -> bool {
        if self.summary == summary && self.content == content {
            return false;
        }

        self.summary = summary;
        self.content = content;
        self.content_bytes = self.content.len() as u64;
        self.token_estimate = estimate_tokens(&self.content);
        self.content_sha256 = content_hash(&self.content);
        self.revision += 1;
        self.last_write = now_rfc3339();
        self.last_write_by = agent.to_string();
        true
    }

    pub fn serialize(&self) -> String {
        let last_read = self
            .last_read
            .clone()
            .unwrap_or_else(|| "NEVER".to_string());
        let tags = self.tags.join(",");
        let task_fields = if self.record_type == "TASK" {
            format!(
                "STATUS={}\nDATE={}\n",
                self.status.as_deref().unwrap_or_default(),
                self.date.as_deref().unwrap_or_default()
            )
        } else {
            String::new()
        };
        format!(
            "LAST_READ={last_read}\n\
             LAST_WRITE={last_write}\n\
             REVISION={revision}\n\
             TYPE={record_type}\n\
             PATH={path}\n\
             CREATED={created}\n\
             CREATED_BY={created_by}\n\
             LAST_READ_BY={last_read_by}\n\
             LAST_WRITE_BY={last_write_by}\n\
             SUMMARY={summary}\n\
             TAGS={tags}\n\
             CONTENT_SHA256={hash}\n\
             CONTENT_BYTES={bytes}\n\
             TOKEN_ESTIMATE={tokens}\n\
             {task_fields}\
             CONTENT_BEGIN\n\
             {content}\n\
             CONTENT_END\n",
            last_read = last_read,
            last_write = self.last_write,
            revision = fixed_width_revision(self.revision),
            record_type = self.record_type,
            path = self.path,
            created = self.created,
            created_by = self.created_by,
            last_read_by = self.last_read_by,
            last_write_by = self.last_write_by,
            summary = self.summary,
            hash = self.content_sha256,
            bytes = self.content_bytes,
            tokens = self.token_estimate,
            content = self.content,
        )
    }

    pub fn parse(raw: &str) -> Result<Self, RecordError> {
        let (header_raw, content) = split_header_and_content(raw)?;

        let mut fields: BTreeMap<&str, String> = BTreeMap::new();
        for line in header_raw.lines() {
            if line.is_empty() {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| RecordError::InvalidField("HEADER_LINE", line.to_string()))?;
            fields.insert(key, value.to_string());
        }

        let get = |name: &'static str| -> Result<String, RecordError> {
            fields
                .get(name)
                .cloned()
                .ok_or(RecordError::MissingField(name))
        };

        let last_read_raw = get("LAST_READ")?;
        let last_read = if last_read_raw == "NEVER" {
            None
        } else {
            Some(last_read_raw)
        };

        let revision_raw = get("REVISION")?;
        let revision: u32 = revision_raw
            .parse()
            .map_err(|_| RecordError::InvalidField("REVISION", revision_raw.clone()))?;

        let content_bytes_raw = get("CONTENT_BYTES")?;
        let content_bytes: u64 = content_bytes_raw
            .parse()
            .map_err(|_| RecordError::InvalidField("CONTENT_BYTES", content_bytes_raw.clone()))?;

        let token_estimate_raw = get("TOKEN_ESTIMATE")?;
        let token_estimate: u64 = token_estimate_raw
            .parse()
            .map_err(|_| RecordError::InvalidField("TOKEN_ESTIMATE", token_estimate_raw.clone()))?;

        let tags_raw = get("TAGS")?;
        let tags: Vec<String> = if tags_raw.is_empty() {
            Vec::new()
        } else {
            tags_raw.split(',').map(|s| s.to_string()).collect()
        };

        let record_type = get("TYPE")?;
        let (status, date) = if record_type == "TASK" {
            (Some(get("STATUS")?), Some(get("DATE")?))
        } else {
            (fields.get("STATUS").cloned(), fields.get("DATE").cloned())
        };

        let record = MemoryRecord {
            last_read,
            last_write: get("LAST_WRITE")?,
            revision,
            record_type,
            path: get("PATH")?,
            created: get("CREATED")?,
            created_by: get("CREATED_BY")?,
            last_read_by: get("LAST_READ_BY")?,
            last_write_by: get("LAST_WRITE_BY")?,
            summary: get("SUMMARY")?,
            tags,
            content_sha256: get("CONTENT_SHA256")?,
            content_bytes,
            token_estimate,
            status,
            date,
            content: content.to_string(),
        };

        if record.content.len() as u64 != record.content_bytes {
            return Err(RecordError::ByteCountMismatch);
        }
        if content_hash(&record.content) != record.content_sha256 {
            return Err(RecordError::HashMismatch);
        }

        Ok(record)
    }
}

fn split_header_and_content(raw: &str) -> Result<(&str, &str), RecordError> {
    let begin_marker = "CONTENT_BEGIN\n";
    let end_marker = "\nCONTENT_END";

    let begin_idx = raw
        .find(begin_marker)
        .ok_or(RecordError::MalformedContentMarkers)?;
    let content_start = begin_idx + begin_marker.len();

    let end_idx = raw
        .rfind(end_marker)
        .filter(|&idx| idx >= content_start)
        .ok_or(RecordError::MalformedContentMarkers)?;

    Ok((&raw[..begin_idx], &raw[content_start..end_idx]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_serialize_and_parse() {
        let record = MemoryRecord::new(
            "blockchain/security/audit/REENTRANCY".to_string(),
            "agent:pi".to_string(),
            "reentrancy audit notes".to_string(),
            normalize_tags("Security, Audit, security"),
            "attacker re-enters withdraw() before balance update".to_string(),
        );
        let serialized = record.serialize();
        let parsed = MemoryRecord::parse(&serialized).expect("parse should succeed");
        assert_eq!(parsed, record);
    }

    #[test]
    fn read_does_not_change_write_or_revision() {
        let mut record = MemoryRecord::new(
            "a/B".to_string(),
            "agent:pi".to_string(),
            "s".to_string(),
            vec![],
            "c".to_string(),
        );

        let write_before = record.last_write.clone();
        let revision_before = record.revision;
        record.touch_read("agent:claude");
        assert_eq!(record.last_write, write_before);
        assert_eq!(record.revision, revision_before);
        assert_eq!(record.last_read_by, "agent:claude");
        assert!(record.last_read.is_some());
    }

    #[test]
    fn normalization_is_noop_or_single_metadata_preserving_mutation() {
        let mut record = MemoryRecord::new(
            "a/RECORD".to_string(),
            "creator".to_string(),
            "OLD SUMMARY".to_string(),
            vec!["tag".to_string()],
            "OLD CONTENT".to_string(),
        );
        record.last_read = Some("2026-01-01T00:00:00Z".to_string());
        record.last_read_by = "reader".to_string();
        let before = record.clone();
        assert!(!record.apply_normalization(
            "OLD SUMMARY".to_string(),
            "OLD CONTENT".to_string(),
            "repairer",
        ));
        assert_eq!(record, before);

        assert!(record.apply_normalization(
            "NEW SUMMARY".to_string(),
            "NEW CONTENT".to_string(),
            "repairer",
        ));
        assert_eq!(record.revision, before.revision + 1);
        assert_eq!(record.path, before.path);
        assert_eq!(record.record_type, before.record_type);
        assert_eq!(record.created, before.created);
        assert_eq!(record.created_by, before.created_by);
        assert_eq!(record.last_read, before.last_read);
        assert_eq!(record.last_read_by, before.last_read_by);
        assert_eq!(record.tags, before.tags);
        assert_eq!(record.last_write_by, "repairer");
        assert_eq!(record.content_sha256, content_hash("NEW CONTENT"));
        assert_eq!(record.content_bytes, 11);
        assert_eq!(record.token_estimate, 3);
    }

    #[test]
    fn write_bumps_revision_and_hash() {
        let mut record = MemoryRecord::new(
            "a/B".to_string(),
            "agent:pi".to_string(),
            "s".to_string(),
            vec![],
            "old".to_string(),
        );
        let old_hash = record.content_sha256.clone();
        record.apply_write("new content".to_string(), "agent:pi");
        assert_eq!(record.revision, 2);
        assert_ne!(record.content_sha256, old_hash);
        assert_eq!(record.content_bytes, "new content".len() as u64);
    }

    #[test]
    fn parse_rejects_tampered_content() {
        let record = MemoryRecord::new(
            "a/B".to_string(),
            "agent:pi".to_string(),
            "s".to_string(),
            vec![],
            "original".to_string(),
        );
        let serialized = record.serialize().replace("original", "tampered!");
        let result = MemoryRecord::parse(&serialized);
        assert!(matches!(
            result,
            Err(RecordError::ByteCountMismatch) | Err(RecordError::HashMismatch)
        ));
    }

    #[test]
    fn parse_rejects_missing_field() {
        let raw = "LAST_WRITE=2026-01-01T00:00:00Z\nCONTENT_BEGIN\nx\nCONTENT_END\n";
        assert_eq!(
            MemoryRecord::parse(raw),
            Err(RecordError::MissingField("LAST_READ"))
        );
    }

    #[test]
    fn fixed_width_revision_is_zero_padded() {
        assert_eq!(fixed_width_revision(7), "00000007");
    }
}
