//! `memory_write`, `memory_append` and `memory_update`.
use crate::arguments::arg_str;
use crate::tasks::task_args;
use mmu_core::{
    normalize_record_input, normalize_tags, update_indexes, ContentEdit, EditedRecord,
    MemoryRecord, NormalizedRecordInput, RecordEdit, StoreError,
};
use serde_json::{json, Value};
use std::path::Path;

fn normalization_json(normalized: &NormalizedRecordInput) -> Value {
    json!({
        "changed": normalized.changed,
        "literal_u2014_count": normalized.literal_u2014_count,
        "em_dash_entity_count": normalized.em_dash_entity_count,
        "protected_token_count": normalized.protected_token_count,
    })
}
fn normalized_answer(record: &MemoryRecord, normalized: &NormalizedRecordInput) -> Value {
    json!({
        "path": record.path,
        "revision": record.revision,
        "content_sha256": record.content_sha256,
        "token_estimate": record.token_estimate,
        "type": record.record_type,
        "normalization": normalization_json(normalized),
    })
}

fn expected_revision(args: &Value) -> Result<u32, String> {
    args.get("expected_revision")
        .and_then(Value::as_u64)
        .and_then(|revision| u32::try_from(revision).ok())
        .ok_or_else(|| "missing required argument 'expected_revision'".to_string())
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("argument '{key}' must be a string")),
    }
}

/// The text change that `content`, `old_text` and `new_text` ask for.
fn content_edit(args: &Value) -> Result<ContentEdit<'_>, String> {
    match (
        optional_str(args, "content")?,
        optional_str(args, "old_text")?,
        optional_str(args, "new_text")?,
    ) {
        (None, None, None) => Ok(ContentEdit::Keep),
        (Some(content), None, None) => Ok(ContentEdit::Replace(content)),
        (None, Some(old), Some(new)) => Ok(ContentEdit::Exchange { old, new }),
        _ => Err("INVALID_EDIT: give content, or old_text with new_text".to_string()),
    }
}

impl crate::McpHandler {
    pub(crate) fn tool_memory_write(&mut self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let summary = arg_str(args, "summary")?;
        let content = arg_str(args, "content")?;
        let agent = arg_str(args, "agent")?;
        let tags = args
            .get("tags")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let task = task_args(args)?;
        let (record_type, status, date) = match task {
            Some((kind, status, date)) if kind == "task" => {
                let (Some(status), Some(date)) = (status, date) else {
                    return Err(
                        "INVALID_TASK: status must be open|done|cancelled and date YYYY-MM-DD"
                            .to_string(),
                    );
                };
                let (status, date) = mmu_core::validate_task_fields(&status, &date)?;
                ("TASK", Some(status), Some(date))
            }
            Some((kind, status, date)) if kind.is_empty() || kind == "memory" => {
                if status.is_some() || date.is_some() {
                    return Err("INVALID_TASK: status/date only apply to type task".to_string());
                }
                ("MEMORY", None, None)
            }
            Some((kind, _, _)) => {
                return Err(format!(
                    "INVALID_TASK: unknown type '{kind}', expected memory|task"
                ))
            }
            None => ("MEMORY", None, None),
        };
        let normalized =
            normalize_record_input(&path, &summary, &content).map_err(|e| e.to_string())?;

        let mut record = MemoryRecord::new(
            path.clone(),
            agent,
            normalized.summary.clone(),
            normalize_tags(&tags),
            normalized.content.clone(),
        );
        record.record_type = record_type.to_string();
        record.status = status;
        record.date = date;
        self.store
            .create_record(Path::new(&path), &record)
            .map_err(|error| match error {
                StoreError::AlreadyExists(_) => {
                    format!("record already exists at '{path}', use memory_update")
                }
                other => other.to_string(),
            })?;
        self.after_mutation(&[Path::new(&path)])?;

        let mut answer = normalized_answer(&record, &normalized);
        answer["action"] = json!("created");
        Ok(answer)
    }

    fn apply_edit(
        &mut self,
        args: &Value,
        edit: RecordEdit<'_>,
        action: &str,
    ) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        let agent = arg_str(args, "agent")?;
        let expected = expected_revision(args)?;
        let rel = Path::new(&path);
        match self.store.edit_record(rel, expected, edit, &agent) {
            Ok(EditedRecord { record, normalized }) => {
                self.after_mutation(&[rel])?;
                let mut answer = normalized_answer(&record, &normalized);
                answer["status"] = json!(record.status);
                answer["date"] = json!(record.date);
                answer["action"] = json!(action);
                Ok(answer)
            }
            Err(StoreError::RevisionConflict { expected, actual }) => {
                let current_hash = self
                    .store
                    .read_record(rel)
                    .map(|r| r.content_sha256)
                    .unwrap_or_default();
                Err(format!(
                    "revision conflict: expected {expected}, current revision is {actual} (hash {current_hash})"
                ))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    pub(crate) fn tool_memory_append(&mut self, args: &Value) -> Result<Value, String> {
        self.check_not_reserved(&arg_str(args, "path")?)?;
        let text = arg_str(args, "text")?;
        let edit = RecordEdit {
            content: ContentEdit::Append(&text),
            ..RecordEdit::default()
        };
        self.apply_edit(args, edit, "appended")
    }

    pub(crate) fn tool_memory_update(&mut self, args: &Value) -> Result<Value, String> {
        self.check_not_reserved(&arg_str(args, "path")?)?;
        let tags = match args.get("tags") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let values = value.as_array().ok_or("argument 'tags' must be an array")?;
                let tags: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
                Some(tags.join(","))
            }
        };
        let edit = RecordEdit {
            content: content_edit(args)?,
            summary: optional_str(args, "summary")?,
            tags,
            task: task_args(args)?,
        };
        if matches!(edit.content, ContentEdit::Keep)
            && edit.summary.is_none()
            && edit.tags.is_none()
            && edit.task.is_none()
        {
            return Err("INVALID_EDIT: nothing to change".to_string());
        }
        self.apply_edit(args, edit, "updated")
    }

    /// Refreshes the INDEX files above changed records. The search index learns the change from the change log.
    pub(crate) fn after_mutation(&self, paths: &[&Path]) -> Result<(), String> {
        update_indexes(&self.store, paths).map_err(|e| e.to_string())
    }
}
