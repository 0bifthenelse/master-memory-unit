//! Shared helpers for the `mmu_mcp` tests.
mod activity;
mod maintenance;
mod moving;
mod protocol;
mod reading;
mod searching;
mod tasks;
mod writing;

use crate::tasks::TASK_CLEANUP_STAMP;
use crate::McpHandler;
use mmu_core::MemoryRecord;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn temp_handler() -> (McpHandler, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_mcp_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let handler = McpHandler::new(&dir).unwrap();
    // Skip the once-a-day task cleanup so tests see only their own calls.
    std::fs::create_dir_all(dir.join("internal")).unwrap();
    mmu_core::atomic_write_bytes(
        &dir.join("internal"),
        TASK_CLEANUP_STAMP,
        mmu_core::record::now_rfc3339().as_bytes(),
    )
    .unwrap();
    (handler, dir)
}

fn write_task_with_last_write(
    handler: &McpHandler,
    path: &str,
    status: &str,
    date: &str,
    days_ago: i64,
) {
    let mut record = MemoryRecord::new(
        path.to_string(),
        "agent:test".to_string(),
        "Task".to_string(),
        vec![],
        "Do it".to_string(),
    );
    record.record_type = "TASK".to_string();
    record.status = Some(status.to_string());
    record.date = Some(date.to_string());
    record.last_write = (time::OffsetDateTime::now_utc() - time::Duration::days(days_ago))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    handler
        .store
        .write_record_atomic(Path::new(path), &record)
        .unwrap();
}

fn days_ago_date(days: i64) -> String {
    let date = (time::OffsetDateTime::now_utc() - time::Duration::days(days)).date();
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

fn call_payload(handler: &mut McpHandler, name: &str, arguments: Value) -> Value {
    let result = handler
        .handle_request("tools/call", &json!({"name": name, "arguments": arguments}))
        .unwrap();
    assert_eq!(result["isError"], false, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}
