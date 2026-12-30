//! Record moves, deletes, restores and permanent purges.
use crate::arguments::arg_str;
use serde_json::{json, Value};
use std::path::Path;

impl crate::McpHandler {
    pub(crate) fn tool_memory_move(&mut self, args: &Value) -> Result<Value, String> {
        let from_path = arg_str(args, "from_path")?;
        self.check_not_reserved(&from_path)?;
        let to_path = arg_str(args, "to_path")?;
        self.check_not_reserved(&to_path)?;

        // Locked and journaled here (not inside MemoryStore::move_record
        // itself) because trash_record/restore_record already acquire this
        // same per-path lock before calling move_record internally; locking
        // inside move_record would deadlock those callers against
        // themselves.
        let _guard =
            mmu_core::RecordLock::acquire(&self.store, &from_path).map_err(|e| e.to_string())?;

        let record_before = self.store.read_record(Path::new(&from_path)).ok();
        let g_before = self.search_generation_now();
        let result = self
            .store
            .move_record(Path::new(&from_path), Path::new(&to_path));

        let _ = mmu_core::append_journal_entry(
            &self.store,
            &mmu_core::JournalEntry {
                operation: "MOVE".to_string(),
                agent: "system".to_string(),
                path: from_path.clone(),
                old_revision: record_before.as_ref().map(|r| r.revision),
                old_hash_prefix: record_before
                    .as_ref()
                    .map(|r| r.content_sha256.chars().take(12).collect())
                    .unwrap_or_default(),
                new_revision: None,
                new_hash_prefix: String::new(),
                result: if result.is_ok() { "OK" } else { "FAILED" }.to_string(),
            },
        );

        result.map_err(|e| e.to_string())?;
        let moved = self.store.read_record(Path::new(&to_path)).ok();
        self.after_mutation(
            g_before,
            &[&from_path, &to_path],
            vec![(from_path.clone(), None), (to_path.clone(), moved)],
            None,
        )?;

        Ok(json!({
            "from_path": from_path,
            "to_path": to_path,
            "action": "moved",
        }))
    }

    pub(crate) fn tool_memory_delete(&mut self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;

        let g_before = self.search_generation_now();
        let trashed = self
            .store
            .trash_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let trashed_str = trashed.to_string_lossy().to_string();
        self.after_mutation(
            g_before,
            &[&path, &trashed_str],
            vec![(path.clone(), None)],
            None,
        )?;

        Ok(json!({
            "path": path,
            "trashed_path": trashed_str,
            "action": "trashed",
        }))
    }

    pub(crate) fn tool_memory_restore(&mut self, args: &Value) -> Result<Value, String> {
        let path = arg_str(args, "path")?;
        self.check_not_reserved(&path)?;
        let trashed_str = format!("trash/{path}");

        let g_before = self.search_generation_now();
        self.store
            .restore_record(Path::new(&path))
            .map_err(|e| e.to_string())?;
        let restored = self.store.read_record(Path::new(&path)).ok();
        self.after_mutation(
            g_before,
            &[&path, &trashed_str],
            vec![(path.clone(), restored)],
            None,
        )?;

        Ok(json!({
            "path": path,
            "action": "restored",
        }))
    }

    pub(crate) fn tool_memory_purge(&mut self, args: &Value) -> Result<Value, String> {
        let trashed_path = arg_str(args, "trashed_path")?;
        self.check_not_reserved(&trashed_path)?;
        let confirm = args
            .get("confirm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirm {
            return Err(
                "confirmation required: pass confirm=true to permanently purge".to_string(),
            );
        }

        let g_before = self.search_generation_now();
        self.store
            .purge_record(Path::new(&trashed_path))
            .map_err(|e| e.to_string())?;
        self.after_mutation(g_before, &[&trashed_path], Vec::new(), Some(1))?;

        Ok(json!({
            "trashed_path": trashed_path,
            "action": "purged",
        }))
    }
}
