use super::*;
use crate::persistent::MemoryStore;
use std::fs;

fn temp_store() -> (MemoryStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_actbus_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = MemoryStore::open(&dir).unwrap();
    (store, dir)
}

#[test]
fn validate_path_accepts_root() {
    assert!(validate_activity_path(""));
}

#[test]
fn validate_path_accepts_normal() {
    assert!(validate_activity_path("samples/tui/ORIENTATION"));
}

#[test]
fn validate_path_rejects_absolute() {
    assert!(!validate_activity_path("/master/memory/x"));
}

#[test]
fn validate_path_rejects_reserved_prefix() {
    assert!(!validate_activity_path("trash/a"));
    assert!(!validate_activity_path("unit/CORE"));
    assert!(!validate_activity_path("internal/search/INDEX"));
}

#[test]
fn validate_path_rejects_dot_and_dotdot() {
    assert!(!validate_activity_path("a/./b"));
    assert!(!validate_activity_path("a/../b"));
}

#[test]
fn validate_path_rejects_empty_components() {
    assert!(!validate_activity_path("a//b"));
}

#[test]
fn validate_path_rejects_control_chars() {
    assert!(!validate_activity_path("a\nb"));
    assert!(!validate_activity_path("a\tb"));
}

#[test]
fn kind_byte_round_trips_all_types() {
    for t in &[
        ActivityEventType::Read,
        ActivityEventType::Write,
        ActivityEventType::Search,
        ActivityEventType::Recall,
        ActivityEventType::CacheHit,
        ActivityEventType::CacheMiss,
        ActivityEventType::Update,
        ActivityEventType::Delete,
    ] {
        let b = kind_byte(*t).unwrap();
        let back = from_kind_byte(b).unwrap();
        assert_eq!(*t, back);
    }
}

#[test]
fn publisher_subscriber_same_process_round_trip() {
    let (_store, dir) = temp_store();
    let mut subscriber = ActivitySubscriber::bind_at(dir.join("activity.sock")).unwrap();
    let publisher = ActivityPublisher::at(dir.join("activity.sock"));

    publisher
        .publish(ActivityEventType::Read, "samples/tui/ORIENTATION")
        .unwrap();

    let events = subscriber.poll(64);
    assert_eq!(events.len(), 1);
    match &events[0] {
        ActivityWireEvent::Single(ev) => {
            assert_eq!(ev.event_type, ActivityEventType::Read);
            assert_eq!(ev.path, "samples/tui/ORIENTATION");
            assert_eq!(ev.namespace, "samples/tui");
        }
        other => panic!("expected Single event, got {other:?}"),
    }

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn subscriber_poll_returns_at_most_limit_events() {
    let (_store, dir) = temp_store();
    let mut subscriber = ActivitySubscriber::bind_at(dir.join("activity.sock")).unwrap();
    let publisher = ActivityPublisher::at(dir.join("activity.sock"));

    for i in 0..10 {
        publisher
            .publish(ActivityEventType::Read, &format!("a/{i}"))
            .unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(10));

    let events = subscriber.poll(5);
    assert_eq!(events.len(), 5);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn rejected_paths_do_not_appear_in_poll() {
    let (_store, dir) = temp_store();
    let mut subscriber = ActivitySubscriber::bind_at(dir.join("activity.sock")).unwrap();
    let publisher = ActivityPublisher::at(dir.join("activity.sock"));

    // This should fail at publish side
    assert!(publisher
        .publish(ActivityEventType::Read, "unit/CORE")
        .is_err());
    // This should succeed at publish but be rejected by subscriber
    // We can test subscriber-side rejection by writing a malformed
    // datagram directly. For the normal path, just verify invalid
    // paths are rejected at publish.

    let events = subscriber.poll(64);
    assert!(events.is_empty());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_subscriber_does_not_block_publisher() {
    let (_store, dir) = temp_store();
    let publisher = ActivityPublisher::at(dir.join("activity.sock"));

    // No subscriber; publish returns NotFound
    let result = publisher.publish(ActivityEventType::Read, "some/path");
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn second_bind_fails_with_already_exists() {
    let (_store, dir) = temp_store();
    let _s1 = ActivitySubscriber::bind_at(dir.join("activity.sock")).unwrap();

    let result = ActivitySubscriber::bind_at(dir.join("activity.sock"));
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn drop_cleans_up_socket_and_lock() {
    let (_store, dir) = temp_store();
    let sock = dir.join("activity.sock");
    let lock = lock_path_for(&sock);
    {
        let _subscriber = ActivitySubscriber::bind_at(sock.clone()).unwrap();
        assert!(lock.exists());
        assert!(sock.exists());
    }
    // After drop, socket and lock should be gone
    assert!(!lock.exists());
    assert!(!sock.exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn stale_lock_removed_when_pid_dead() {
    let (_store, dir) = temp_store();
    let sock = dir.join("activity.sock");
    let lp = lock_path_for(&sock);
    // Write a stale lock with a non-existent PID
    fs::write(&lp, b"999999999\n").unwrap();

    // Bind should succeed (the stale PID won't be in /proc)
    let _subscriber = ActivitySubscriber::bind_at(sock.clone()).unwrap();
    // Lock should exist now with our real PID
    assert!(lp.exists());
    let content = fs::read_to_string(&lp).unwrap();
    assert_eq!(content.trim(), format!("{}", std::process::id()));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn empty_path_is_valid_root_pulse() {
    let (_store, dir) = temp_store();
    let mut subscriber = ActivitySubscriber::bind_at(dir.join("activity.sock")).unwrap();
    let publisher = ActivityPublisher::at(dir.join("activity.sock"));

    publisher.publish(ActivityEventType::Read, "").unwrap();

    let events = subscriber.poll(64);
    assert_eq!(events.len(), 1);
    match &events[0] {
        ActivityWireEvent::Single(ev) => {
            assert_eq!(ev.path, "");
            assert_eq!(ev.namespace, "");
        }
        other => panic!("expected Single event, got {other:?}"),
    }

    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(test)]
mod wire_tests {
    use super::super::*;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_actbus_wire_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    #[test]
    fn start_and_complete_datagrams_round_trip_through_parse_datagram() {
        let now = Instant::now();

        let mut start_buf = Vec::new();
        start_buf.extend_from_slice(MAGIC);
        start_buf.push(EVENT_KIND_START);
        start_buf.push(kind_byte(ActivityEventType::Write).unwrap());
        start_buf.extend_from_slice(&42u64.to_be_bytes());
        start_buf.extend_from_slice(b"cortex/RULE");

        match ActivitySubscriber::parse_datagram(&start_buf, now) {
            Some(ActivityWireEvent::Start {
                op_id,
                event_type,
                path,
                namespace,
                ..
            }) => {
                assert_eq!(op_id, 42);
                assert_eq!(event_type, ActivityEventType::Write);
                assert_eq!(path, "cortex/RULE");
                assert_eq!(namespace, "cortex");
            }
            other => panic!("expected Start event, got {other:?}"),
        }

        let mut complete_buf = Vec::new();
        complete_buf.extend_from_slice(MAGIC);
        complete_buf.push(EVENT_KIND_COMPLETE);
        complete_buf.extend_from_slice(&42u64.to_be_bytes());

        match ActivitySubscriber::parse_datagram(&complete_buf, now) {
            Some(ActivityWireEvent::Complete { op_id, .. }) => assert_eq!(op_id, 42),
            other => panic!("expected Complete event, got {other:?}"),
        }
    }

    #[test]
    fn start_with_empty_path_round_trips_as_root_activity() {
        let now = Instant::now();
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_START);
        buf.push(kind_byte(ActivityEventType::Read).unwrap());
        buf.extend_from_slice(&7u64.to_be_bytes());
        // no path bytes appended: empty path

        match ActivitySubscriber::parse_datagram(&buf, now) {
            Some(ActivityWireEvent::Start { op_id, path, .. }) => {
                assert_eq!(op_id, 7);
                assert_eq!(path, "");
            }
            other => panic!("expected Start event, got {other:?}"),
        }
    }

    #[test]
    fn truncated_start_datagram_does_not_panic_and_is_skipped() {
        let now = Instant::now();
        // Too short to contain a full header (magic + kind + base_kind + op_id).
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_START);
        buf.push(kind_byte(ActivityEventType::Read).unwrap());
        buf.extend_from_slice(&[0u8, 1, 2]); // only 3 of 8 op_id bytes

        assert!(ActivitySubscriber::parse_datagram(&buf, now).is_none());
    }

    #[test]
    fn truncated_complete_datagram_does_not_panic_and_is_skipped() {
        let now = Instant::now();
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_COMPLETE);
        buf.extend_from_slice(&[0u8, 1, 2]); // only 3 of 8 op_id bytes

        assert!(ActivitySubscriber::parse_datagram(&buf, now).is_none());
    }

    #[test]
    fn garbage_buffer_for_new_kinds_never_panics() {
        let now = Instant::now();
        for buf in [
            Vec::new(),
            vec![0xff; 3],
            {
                let mut b = MAGIC.to_vec();
                b.push(EVENT_KIND_START);
                b
            },
            {
                let mut b = MAGIC.to_vec();
                b.push(EVENT_KIND_COMPLETE);
                b
            },
        ] {
            assert!(ActivitySubscriber::parse_datagram(&buf, now).is_none());
        }
    }

    #[test]
    fn start_and_complete_publish_round_trip_end_to_end() {
        let (_store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind_at(dir.join("activity.sock")).unwrap();
        let publisher = ActivityPublisher::at(dir.join("activity.sock"));

        publisher
            .publish_start(1, ActivityEventType::Write, "cortex/RULE")
            .unwrap();
        publisher.publish_complete(1, "cortex/RULE").unwrap();

        let events = subscriber.poll(64);
        assert_eq!(events.len(), 2);
        match &events[0] {
            ActivityWireEvent::Start { op_id, path, .. } => {
                assert_eq!(*op_id, 1);
                assert_eq!(path, "cortex/RULE");
            }
            other => panic!("expected Start event, got {other:?}"),
        }
        match &events[1] {
            ActivityWireEvent::Complete { op_id, .. } => assert_eq!(*op_id, 1),
            other => panic!("expected Complete event, got {other:?}"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn activity_scope_publishes_start_then_complete_on_drop() {
        let (_store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind_at(dir.join("activity.sock")).unwrap();
        let publisher = ActivityPublisher::at(dir.join("activity.sock"));
        let gen = OpIdGen::new();

        {
            let _scope =
                ActivityScope::begin(&publisher, &gen, ActivityEventType::Read, "cortex/RULE");
            let events = subscriber.poll(64);
            assert_eq!(events.len(), 1);
            assert!(matches!(events[0], ActivityWireEvent::Start { .. }));
        }
        // Drop published the completion.
        let events = subscriber.poll(64);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], ActivityWireEvent::Complete { .. }));

        std::fs::remove_dir_all(&dir).ok();
    }
}
