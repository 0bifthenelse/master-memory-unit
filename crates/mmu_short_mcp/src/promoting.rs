use mmu_core::{
    normalize_record_input, normalize_tags, resolve_input_path, short_key, update_index_for_record,
    MemoryRecord,
};
use serde_json::{json, Value};
use std::path::Path;

use crate::{arg_str, ShortMcpHandler};

impl ShortMcpHandler {
    pub(super) fn tool_short_promote(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = arg_str(args, "namespace")?;
        let key = arg_str(args, "key")?;
        let persistent_path = resolve_input_path(&arg_str(args, "persistent_path")?, true)?;
        let summary = arg_str(args, "summary")?;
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

        let redis_key = short_key(&namespace, &key);
        let entry = self
            .redis
            .get(&redis_key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no short-term entry at '{redis_key}'"))?;

        if self.store.read_record(Path::new(&persistent_path)).is_ok() {
            return Err(format!(
                "persistent record already exists at '{persistent_path}'"
            ));
        }

        let normalized = normalize_record_input(&persistent_path, &summary, &entry.content)
            .map_err(|e| e.to_string())?;
        let record = MemoryRecord::new(
            persistent_path.clone(),
            entry.agent.clone(),
            normalized.summary.clone(),
            normalize_tags(&tags),
            normalized.content.clone(),
        );
        let generation = self.store.search_generation().unwrap_or(u64::MAX);
        self.store
            .write_record_atomic(Path::new(&persistent_path), &record)
            .map_err(|e| e.to_string())?;

        update_index_for_record(&self.store, Path::new(&persistent_path))
            .map_err(|e| e.to_string())?;
        let change = vec![(persistent_path, Some(record.clone()))];
        self.search
            .apply_changes(&self.store, generation, 1, change);

        Ok(json!({
            "redis_key": redis_key,
            "persistent_path": record.path,
            "revision": record.revision,
            "content_sha256": record.content_sha256,
            "normalization": {
                "changed": normalized.changed,
                "literal_u2014_count": normalized.literal_u2014_count,
                "em_dash_entity_count": normalized.em_dash_entity_count,
                "protected_token_count": normalized.protected_token_count,
            },
            "action": "promoted",
        }))
    }
}
