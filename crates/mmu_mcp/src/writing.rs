//! Record writes, appends, updates and incremental index maintenance.
use crate::arguments::arg_str;
use crate::tasks::task_args;
use mmu_core::search::cache::search_visible;
use mmu_core::{
    normalize_record_input, normalize_tags, update_index_for_record, MemoryRecord,
    NormalizedRecordInput,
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
struct RevisionedWrite {
    path: String,
    expected_revision: u32,
    new_content: String,
    normalized: NormalizedRecordInput,
    agent: String,
    action: &'static str,
    replacement_tags: Option<String>,
    task: Option<mmu_core::persistent::TaskUpdate>,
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

        if self.store.read_record(Path::new(&path)).is_ok() {
            return Err(format!(
                "record already exists at '{path}', use memory_update"
            ));
        }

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
        let g_before = self.search_generation_now();
        self.store
            .write_record_atomic(Path::new(&path), &record)
            .map_err(|e| e.to_string())?;

        self.after_mutation(
            g_before,
            &[&path],
            vec![(path.clone(), Some(record.clone()))],
            None,
        )?;

        Ok(json!({
            "path": record.path,
            "revision": record.revision,
            "content_sha256": record.content_sha256,
            "token_estimate": record.token_estimate,
            "type": record.record_type,
            "normalization": normalization_json(&normalized),
            "action": "created",
        }))
    }

    fn apply_revisioned_write(&mut self, params: RevisionedWrite) -> Result<Value, String> {
        let RevisionedWrite {
            path,
            expected_revision,
            new_content,
            normalized,
            agent,
            action,
            replacement_tags,
            task,
        } = params;
        let g_before = self.search_generation_now();
        match self.store.write_with_expected_revision_and_tags(
            Path::new(&path),
            expected_revision,
            new_content,
            &agent,
            replacement_tags,
            task,
        ) {
            Ok(record) => {
                self.after_mutation(
                    g_before,
                    &[&path],
                    vec![(path.clone(), Some(record.clone()))],
                    None,
                )?;
                Ok(json!({
                    "path": record.path,
                    "revision": record.revision,
                    "content_sha256": record.content_sha256,
                    "token_estimate": record.token_estimate,
                    "type": record.record_type,
                    "status": record.status,
                    "date": record.date,
                    "normalization": normalization_json(&normalized),
                    "action": action,
                }))
            }
            Err(mmu_core::StoreError::RevisionConflict { expected, actual }) => {
                let current_hash = self
                    .store
                    .read_record(Path::new(&path))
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
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let text = arg_str(args, "text")?;
        let agent = arg_str(args, "agent")?;
        let expected_revision =
            args.get("expected_revision")
                .and_then(Value::as_u64)
                .ok_or("missing required argument 'expected_revision'")? as u32;

        let current = self
            .store
            .read_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let new_content = format!("{}{}", current.content, text);
        mmu_core::persistent::check_record_size(Path::new(&path), &new_content)
            .map_err(|e| e.to_string())?;
        let normalized = normalize_record_input(&path, &current.summary, &new_content)
            .map_err(|e| e.to_string())?;

        self.apply_revisioned_write(RevisionedWrite {
            path,
            expected_revision,
            new_content: normalized.content.clone(),
            normalized,
            agent,
            action: "appended",
            replacement_tags: None,
            task: None,
        })
    }

    pub(crate) fn tool_memory_update(&mut self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let content = arg_str(args, "content")?;
        let agent = arg_str(args, "agent")?;
        let expected_revision =
            args.get("expected_revision")
                .and_then(Value::as_u64)
                .ok_or("missing required argument 'expected_revision'")? as u32;
        let replacement_tags = args
            .get("tags")
            .map(|value| {
                let values = value
                    .as_array()
                    .ok_or("argument 'tags' must be an array".to_string())?;
                Ok::<String, String>(
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(","),
                )
            })
            .transpose()?;
        let task = task_args(args)?;
        let current = self
            .store
            .read_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let normalized =
            normalize_record_input(&path, &current.summary, &content).map_err(|e| e.to_string())?;

        self.apply_revisioned_write(RevisionedWrite {
            path,
            expected_revision,
            new_content: normalized.content.clone(),
            normalized,
            agent,
            action: "updated",
            replacement_tags,
            task,
        })
    }

    /// Incrementally refreshes INDEX files for `index_paths` and applies the
    /// search delta. `expected_bumps` defaults to one generation advance when
    /// any change is search-visible.
    pub(crate) fn after_mutation(
        &mut self,
        g_before: u64,
        index_paths: &[&str],
        changes: Vec<(String, Option<MemoryRecord>)>,
        expected_bumps: Option<u64>,
    ) -> Result<(), String> {
        for path in index_paths {
            update_index_for_record(&self.store, Path::new(path)).map_err(|e| e.to_string())?;
        }
        let expected = expected_bumps
            .unwrap_or_else(|| u64::from(index_paths.iter().any(|path| search_visible(path))));
        self.search
            .apply_changes(&self.store, g_before, expected, changes);
        Ok(())
    }
}
