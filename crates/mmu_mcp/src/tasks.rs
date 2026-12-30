//! Agenda, task cleanup, periodic cleanup stamp and task argument parsing.
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

pub(crate) const TASK_CLEANUP_STAMP: &str = "TASK_CLEANUP_LAST";
const TASK_CLEANUP_INTERVAL_SECONDS: i64 = 24 * 3600;
const CLEANUP_CHECK_INTERVAL: Duration = Duration::from_secs(3600);

impl crate::McpHandler {
    /// Open tasks with a date up to `days` after today, oldest date first.
    pub(crate) fn tool_memory_agenda(&mut self, args: &Value) -> Result<Value, String> {
        let namespace = args.get("namespace_filter").and_then(Value::as_str);
        let days = match args.get("days") {
            None | Some(Value::Null) => Some(14),
            Some(value) => value.as_i64(),
        }
        .filter(|days| (0..=366).contains(days))
        .ok_or("INVALID_DAYS: use a number from 0 to 366")?;
        let today = time::OffsetDateTime::now_utc().date();
        let last = (today + time::Duration::days(days)).to_string();
        let today = today.to_string();

        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;
        // Dates are YYYY-MM-DD, so their text order is their time order.
        let mut tasks: Vec<_> = index
            .records()
            .filter(|meta| meta.record_type == "TASK" && meta.status.as_deref() == Some("open"))
            .filter(|meta| meta.is_below(namespace))
            .filter_map(|meta| Some((meta.date.as_deref().filter(|date| **date <= *last)?, meta)))
            .collect();
        tasks.sort_by_key(|(date, _)| *date);

        Ok(json!({
            "today": today,
            "tasks": tasks.iter().map(|(date, meta)| json!({
                "path": meta.path,
                "date": date,
                "overdue": *date < today.as_str(),
                "summary": meta.summary,
            })).collect::<Vec<_>>(),
        }))
    }

    pub(crate) fn tool_memory_task_cleanup(&mut self, args: &Value) -> Result<Value, String> {
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.task_cleanup(dry_run)
    }

    /// Finds expired task records and, unless `dry_run`, moves them to trash.
    /// Records under a top-level directory that owns its own `internal/`
    /// (a nested store) are left to that store's process.
    fn task_cleanup(&mut self, dry_run: bool) -> Result<Value, String> {
        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;
        let now = time::OffsetDateTime::now_utc();
        let root = self.store.root();
        let expired: Vec<(String, String, String, &'static str)> = index
            .records()
            .filter(|meta| meta.record_type == "TASK")
            .filter(|meta| {
                let first = meta.path.split('/').next().unwrap_or_default();
                !root.join(first).join("internal").is_dir()
            })
            .filter_map(|meta| {
                let status = meta.status.clone().unwrap_or_default();
                let date = meta.date.clone().unwrap_or_default();
                let reason =
                    mmu_core::record::task_expiry_reason(&status, &date, &meta.last_write, now)?;
                Some((meta.path.clone(), status, date, reason))
            })
            .collect();

        let mut trashed = 0u64;
        if !dry_run && !expired.is_empty() {
            let g_before = self.search_generation_now();
            let mut index_paths = Vec::new();
            let mut changes = Vec::new();
            let mut first_error = None;
            for (path, _, _, _) in &expired {
                match self.store.trash_record(Path::new(path)) {
                    Ok(trash_path) => {
                        trashed += 1;
                        index_paths.push(path.clone());
                        index_paths.push(trash_path.to_string_lossy().to_string());
                        changes.push((path.clone(), None));
                    }
                    Err(error) => {
                        first_error.get_or_insert(format!("{path}: {error}"));
                    }
                }
            }
            let refs: Vec<&str> = index_paths.iter().map(String::as_str).collect();
            self.after_mutation(g_before, &refs, changes, Some(trashed))?;
            if let Some(error) = first_error {
                return Err(format!(
                    "task cleanup trashed {trashed} record(s) then failed: {error}"
                ));
            }
        }

        Ok(json!({
            "expired": expired.iter().map(|(path, status, date, reason)| json!({
                "path": path,
                "status": status,
                "date": date,
                "reason": reason,
            })).collect::<Vec<_>>(),
            "trashed": trashed,
            "dry_run": dry_run,
        }))
    }

    /// Runs the task cleanup at most once per 24h, tracked by a stamp file.
    /// The stamp is read at most once per hour per process. Failures are
    /// logged and never change the triggering tool's result.
    pub(crate) fn run_periodic_task_cleanup(&mut self) {
        let now = Instant::now();
        if self.next_cleanup_check.is_some_and(|next| now < next) {
            return;
        }
        self.next_cleanup_check = Some(now + CLEANUP_CHECK_INTERVAL);
        let internal = self.store.root().join("internal");
        let stamp = fs::read_to_string(internal.join(TASK_CLEANUP_STAMP)).ok();
        if !mmu_core::record::rfc3339_stale(stamp.as_deref(), TASK_CLEANUP_INTERVAL_SECONDS) {
            return;
        }
        if let Err(error) = self.task_cleanup(false) {
            eprintln!("[master-memory-unit] task cleanup failed: {error}");
        }
        let written = fs::create_dir_all(&internal).and_then(|()| {
            mmu_core::atomic_write_bytes(
                &internal,
                TASK_CLEANUP_STAMP,
                mmu_core::record::now_rfc3339().as_bytes(),
            )
        });
        if let Err(error) = written {
            eprintln!("[master-memory-unit] task cleanup failed: {error}");
        }
    }
}

/// Parses optional task arguments `(type, status, date)`. Returns None when
/// none of them is present. `type` is lowercased; empty means unchanged.
pub(crate) fn task_args(args: &Value) -> Result<Option<mmu_core::persistent::TaskUpdate>, String> {
    let field = |key: &str| -> Result<Option<String>, String> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(format!("argument '{key}' must be a string")),
        }
    };
    let kind = field("type")?;
    let status = field("status")?;
    let date = field("date")?;
    if kind.is_none() && status.is_none() && date.is_none() {
        return Ok(None);
    }
    Ok(Some((
        kind.map(|k| k.trim().to_ascii_lowercase())
            .unwrap_or_default(),
        status,
        date,
    )))
}
