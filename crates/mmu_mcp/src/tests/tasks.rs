//! Task record and cleanup tests.
use super::{call_payload, days_ago_date, temp_handler, write_task_with_last_write};
use serde_json::json;

#[test]
fn task_records_require_fields_and_expire() {
    let (mut handler, dir) = temp_handler();
    let missing = handler
            .handle_request(
                "tools/call",
                &json!({"name": "memory_write", "arguments": {"path": "todo/NO_DATE", "summary": "S", "content": "C", "agent": "agent:test", "type": "task", "status": "open"}}),
            )
            .unwrap();
    assert_eq!(missing["isError"], true);
    let created = call_payload(
        &mut handler,
        "memory_write",
        json!({"path": "todo/FRESH", "summary": "S", "content": "C", "agent": "agent:test", "type": "task", "status": "Open", "date": days_ago_date(0)}),
    );
    assert_eq!(created["type"], "TASK");

    write_task_with_last_write(&handler, "todo/CLOSED_OLD", "done", "2026-11-01", 8);
    write_task_with_last_write(&handler, "todo/CLOSED_NEW", "done", "2026-11-01", 2);
    write_task_with_last_write(&handler, "todo/OPEN_LATE", "open", &days_ago_date(15), 0);
    write_task_with_last_write(&handler, "todo/OPEN_SOON", "open", &days_ago_date(10), 0);
    // An ordinary folder named `internal` does not protect its neighbours.
    write_task_with_last_write(
        &handler,
        "project/internal/NOTE",
        "open",
        &days_ago_date(0),
        0,
    );
    write_task_with_last_write(&handler, "project/shop/OLD", "done", "2026-11-01", 8);

    let preview = call_payload(
        &mut handler,
        "memory_task_cleanup",
        json!({"dry_run": true}),
    );
    let expired: Vec<(String, String)> = preview["expired"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["path"].as_str().unwrap().to_string(),
                e["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        expired,
        vec![
            ("project/shop/OLD".to_string(), "closed_expired".to_string()),
            ("todo/CLOSED_OLD".to_string(), "closed_expired".to_string()),
            ("todo/OPEN_LATE".to_string(), "overdue_expired".to_string()),
        ]
    );
    assert_eq!(preview["trashed"], 0);
    assert!(dir.join("todo/CLOSED_OLD").exists());

    let run = call_payload(&mut handler, "memory_task_cleanup", json!({}));
    assert_eq!(run["trashed"], 3);
    assert!(!dir.join("todo/CLOSED_OLD").exists());
    assert!(dir.join("trash/todo/CLOSED_OLD").exists());
    assert!(dir.join("todo/OPEN_SOON").exists());
    let after = call_payload(
        &mut handler,
        "memory_task_cleanup",
        json!({"dry_run": true}),
    );
    assert!(after["expired"].as_array().unwrap().is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn agenda_lists_open_tasks_inside_the_window_oldest_first() {
    let (mut handler, dir) = temp_handler();
    write_task_with_last_write(&handler, "todo/TODAY", "open", &days_ago_date(0), 0);
    write_task_with_last_write(&handler, "todo/OVERDUE", "open", &days_ago_date(1), 0);
    write_task_with_last_write(&handler, "todo/LAST_DAY", "open", &days_ago_date(-3), 0);
    write_task_with_last_write(&handler, "todo/LATER", "open", &days_ago_date(-4), 0);
    write_task_with_last_write(&handler, "todo/DONE", "done", &days_ago_date(0), 0);

    let agenda = call_payload(&mut handler, "memory_agenda", json!({"days": 3}));
    assert_eq!(agenda["today"], days_ago_date(0));
    let tasks: Vec<_> = agenda["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| (task["path"].as_str().unwrap(), &task["overdue"]))
        .collect();
    assert_eq!(
        tasks,
        [
            ("todo/OVERDUE", &json!(true)),
            ("todo/TODAY", &json!(false)),
            ("todo/LAST_DAY", &json!(false)),
        ]
    );
    std::fs::remove_dir_all(&dir).ok();
}
