use super::*;
use crate::json;

#[test]
fn promote_creates_a_readable_persistent_record() {
    let (mut handler, _server, memory_root) = temp_handler();
    let put_call = json!({
        "name": "short_put",
        "arguments": {"namespace": "ns1", "key": "k1", "content": "PROMOTABLE INSIGHT", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &put_call).unwrap();

    let promote_call = json!({
        "name": "short_promote",
        "arguments": {
            "namespace": "ns1",
            "key": "k1",
            "persistent_path": "blockchain/security/audit/PROMOTED",
            "summary": "PROMOTED INSIGHT",
            "tags": ["security"]
        }
    });
    let result = handler.handle_request("tools/call", &promote_call).unwrap();
    assert_eq!(result["isError"], false);

    let store = MemoryStore::open(&memory_root).unwrap();
    let record = store
        .read_record(Path::new("blockchain/security/audit/PROMOTED"))
        .unwrap();
    assert_eq!(record.content, "PROMOTABLE INSIGHT");
    assert_eq!(record.summary, "PROMOTED INSIGHT");
    std::fs::remove_dir_all(&memory_root).ok();
}
#[test]
fn promote_publishes_start_then_complete_around_persistent_path() {
    let (mut handler, _server, memory_root) = temp_handler();
    let activity_socket = memory_root.join("activity.sock");
    let mut subscriber = mmu_core::ActivitySubscriber::bind_at(activity_socket.clone()).unwrap();
    handler.publisher = mmu_core::ActivityPublisher::at(activity_socket);

    let put_call = json!({
        "name": "short_put",
        "arguments": {"namespace": "ns1", "key": "k1", "content": "PROMOTABLE INSIGHT", "agent": "agent:test"}
    });
    handler.handle_request("tools/call", &put_call).unwrap();

    let promote_call = json!({
        "name": "short_promote",
        "arguments": {
            "namespace": "ns1",
            "key": "k1",
            "persistent_path": "blockchain/security/audit/PROMOTED",
            "summary": "PROMOTED INSIGHT",
            "tags": ["security"]
        }
    });
    handler.handle_request("tools/call", &promote_call).unwrap();

    let events = subscriber.poll(64);
    let mut saw_start = false;
    let mut saw_complete = false;
    for event in &events {
        match event {
            mmu_core::ActivityWireEvent::Start {
                path, event_type, ..
            } => {
                if path == "blockchain/security/audit/PROMOTED" {
                    assert_eq!(*event_type, ActivityEventType::Write);
                    saw_start = true;
                }
            }
            mmu_core::ActivityWireEvent::Complete { .. } => saw_complete = true,
            _ => {}
        }
    }
    assert!(saw_start, "expected a Start event for the promoted path");
    assert!(
        saw_complete,
        "expected a Complete event for the promote scope"
    );

    std::fs::remove_dir_all(&memory_root).ok();
}
