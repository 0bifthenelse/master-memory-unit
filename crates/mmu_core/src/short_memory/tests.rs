use super::*;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct TestRedis {
    child: Option<Child>,
    dir: PathBuf,
    config_path: PathBuf,
    socket_path: PathBuf,
    pub addr: String,
}

impl TestRedis {
    fn start() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mmu_short_memory_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // A unix socket confined to this test's own unique temp dir can
        // never collide with another concurrently-running test's instance.
        let socket_path = dir.join("REDIS.SOCK");
        let config_path = dir.join("redis.conf");
        {
            let mut file = std::fs::File::create(&config_path).unwrap();
            writeln!(
                file,
                "port 0\nunixsocket {}\ndir {}\nmaxmemory 8gb\nmaxmemory-policy allkeys-lru\nappendonly no\nsave \"\"\nprotected-mode no\ndaemonize no\ndatabases 1\n",
                socket_path.display(),
                dir.display()
            )
            .unwrap();
        }

        let mut redis = TestRedis {
            child: None,
            addr: format!("redis+unix://{}", socket_path.display()),
            dir,
            config_path,
            socket_path,
        };
        redis.restart();
        redis
    }

    fn restart(&mut self) {
        self.stop();
        let child = Command::new("redis-server")
            .arg(&self.config_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("redis-server must be installed to run short_memory live tests");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if UnixStream::connect(&self.socket_path).is_ok() {
                break;
            }
            if Instant::now() > deadline {
                panic!(
                    "redis-server did not become ready on socket {}",
                    self.socket_path.display()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.child = Some(child);
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for TestRedis {
    fn drop(&mut self) {
        self.stop();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

#[test]
fn key_builders_use_versioned_prefix() {
    assert_eq!(
        short_key("blockchain", "note1"),
        "MMU:V1:SHORT:blockchain:note1"
    );
    assert_eq!(pack_key("abc123"), "MMU:V1:PACK:abc123");
    assert_eq!(session_key("sess-1"), "MMU:V1:SESSION:sess-1");
    assert_eq!(result_key("fp1"), "MMU:V1:RESULT:fp1");
    assert_eq!(lock_key("resource1"), "MMU:V1:LOCK:resource1");
    assert_eq!(meta_key("k1"), "MMU:V1:META:k1");
}

#[test]
fn entry_round_trips_through_serialize_and_parse() {
    let mut entry = ShortEntry::new(
        ShortEntryType::Short,
        "blockchain:note1".to_string(),
        "agent:pi".to_string(),
        "cached reasoning about reentrancy".to_string(),
    );
    entry.fingerprint = "fp-abc".to_string();
    entry.ttl_seconds = Some(3600);

    let serialized = entry.serialize();
    let parsed = ShortEntry::parse(&serialized).unwrap();
    assert_eq!(parsed, entry);
}

#[test]
fn entry_without_ttl_round_trips_with_none() {
    let entry = ShortEntry::new(
        ShortEntryType::Pack,
        "pack1".to_string(),
        "agent:pi".to_string(),
        "packed content".to_string(),
    );
    let parsed = ShortEntry::parse(&entry.serialize()).unwrap();
    assert_eq!(parsed.ttl_seconds, None);
}

#[test]
fn touch_access_updates_last_access_only() {
    let mut entry = ShortEntry::new(
        ShortEntryType::Meta,
        "k".to_string(),
        "agent:pi".to_string(),
        "c".to_string(),
    );
    let created_before = entry.created_at.clone();
    entry.touch_access();
    assert_eq!(entry.created_at, created_before);
}

#[test]
fn parse_rejects_malformed_header() {
    assert!(ShortEntry::parse("not enough fields\ncontent").is_none());
}

#[test]
fn live_put_then_get_round_trips() {
    let server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();

    let entry = ShortEntry::new(
        ShortEntryType::Short,
        "namespace:key1".to_string(),
        "agent:pi".to_string(),
        "cached content".to_string(),
    );
    let key = short_key("namespace", "key1");
    client.put(&key, &entry).unwrap();

    let fetched = client.get(&key).unwrap().unwrap();
    assert_eq!(fetched.content, "cached content");
}

#[test]
fn live_delete_removes_the_entry() {
    let server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();

    let entry = ShortEntry::new(
        ShortEntryType::Meta,
        "k".to_string(),
        "agent:pi".to_string(),
        "c".to_string(),
    );
    let key = meta_key("k");
    client.put(&key, &entry).unwrap();
    assert!(client.get(&key).unwrap().is_some());

    assert!(client.delete(&key).unwrap());
    assert!(client.get(&key).unwrap().is_none());
    assert!(client.get(&key).unwrap().is_none());
}

#[test]
fn live_ttl_entry_expires() {
    let server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();

    let mut entry = ShortEntry::new(
        ShortEntryType::Result,
        "r1".to_string(),
        "agent:pi".to_string(),
        "temporary".to_string(),
    );
    entry.ttl_seconds = Some(1);
    let key = result_key("r1");
    client.put(&key, &entry).unwrap();
    assert!(client.get(&key).unwrap().is_some());

    std::thread::sleep(Duration::from_millis(1200));
    assert!(client.get(&key).unwrap().is_none());
}

#[test]
fn live_cleanup_oldest_first_keeps_only_newest_entries() {
    let server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();

    let timestamps = [
        "2026-01-01T00:00:00Z",
        "2026-01-02T00:00:00Z",
        "2026-01-03T00:00:00Z",
        "2026-01-04T00:00:00Z",
        "2026-01-05T00:00:00Z",
    ];
    for (i, ts) in timestamps.iter().enumerate() {
        let mut entry = ShortEntry::new(
            ShortEntryType::Short,
            format!("cleanup:{i}"),
            "agent:pi".to_string(),
            "c".to_string(),
        );
        entry.created_at = ts.to_string();
        let key = short_key("cleanup", &i.to_string());
        client.put(&key, &entry).unwrap();
    }

    let removed = client
        .cleanup_oldest_first("MMU:V1:SHORT:cleanup:*", 2)
        .unwrap();
    assert_eq!(removed.len(), 3);

    assert!(client.get(&short_key("cleanup", "0")).unwrap().is_none());
    assert!(client.get(&short_key("cleanup", "1")).unwrap().is_none());
    assert!(client.get(&short_key("cleanup", "2")).unwrap().is_none());
    assert!(client.get(&short_key("cleanup", "3")).unwrap().is_some());
    assert!(client.get(&short_key("cleanup", "4")).unwrap().is_some());
}

#[test]
fn live_get_many_batches_and_skips_missing_keys() {
    let server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();

    let mut entries = Vec::new();
    for i in 0..300u32 {
        let key = short_key("many", &i.to_string());
        let entry = ShortEntry::new(
            ShortEntryType::Short,
            format!("many:{i}"),
            "agent:pi".to_string(),
            format!("value {i}"),
        );
        client.put(&key, &entry).unwrap();
        entries.push((key, entry.serialize()));
    }

    let missing = short_key("many", "absent");
    let mut query: Vec<String> = Vec::new();
    for (i, (key, _)) in entries.iter().enumerate() {
        if i == 100 {
            query.push(missing.clone());
        }
        query.push(key.clone());
    }
    query.push(missing);

    assert_eq!(client.get_many(&query).unwrap(), entries);
}

#[test]
fn live_scan_keys_and_memory_stats() {
    let server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();

    for i in 0..3 {
        let entry = ShortEntry::new(
            ShortEntryType::Short,
            format!("scan:{i}"),
            "agent:pi".to_string(),
            "c".to_string(),
        );
        client
            .put(&short_key("scanns", &i.to_string()), &entry)
            .unwrap();
    }

    let keys = client.scan_keys("MMU:V1:SHORT:scanns:*").unwrap();
    assert_eq!(keys.len(), 3);
    assert_eq!(client.dbsize().unwrap(), 3);

    let stats = client.memory_stats().unwrap();
    assert!(stats.used_memory_bytes.is_some());
    assert_eq!(stats.maxmemory_policy.as_deref(), Some("allkeys-lru"));
}

#[test]
fn live_unix_socket_instances_do_not_share_keys() {
    let first = TestRedis::start();
    let second = TestRedis::start();
    let mut first_client = ShortMemoryClient::new(&first.addr).unwrap();
    let mut second_client = ShortMemoryClient::new(&second.addr).unwrap();
    let entry = ShortEntry::new(
        ShortEntryType::Short,
        "isolated:key".to_string(),
        "agent:test".to_string(),
        "private".to_string(),
    );
    let key = short_key("isolated", "key");
    first_client.put(&key, &entry).unwrap();
    assert!(first_client.get(&key).unwrap().is_some());
    assert!(second_client.get(&key).unwrap().is_none());
}

#[test]
fn live_client_recovers_after_redis_restart() {
    let mut server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();
    assert_eq!(client.ping().unwrap(), "PONG");

    server.stop();
    server.restart();
    assert_eq!(client.ping().unwrap(), "PONG");

    server.stop();
    let error = client.ping().unwrap_err();
    assert!(error.starts_with("SHORT_MEMORY_UNAVAILABLE: "), "{error}");

    server.restart();
    assert_eq!(client.ping().unwrap(), "PONG");
}

#[test]
fn live_lock_and_unlock() {
    let server = TestRedis::start();
    let mut client = ShortMemoryClient::new(&server.addr).unwrap();

    let taken = client.lock("file/a", "agent:a", "editing", 1).unwrap();
    assert!(taken.acquired);
    assert_eq!(taken.holder, "agent:a");
    assert_eq!(taken.note, "editing");
    assert_eq!(taken.expires_in_seconds, 1);

    let refused = client.lock("file/a", "agent:b", "try", 30).unwrap();
    assert!(!refused.acquired);
    assert_eq!(refused.holder, "agent:a");
    assert_eq!(refused.note, "editing");

    let renewed = client
        .lock("file/a", "agent:a", "still editing", 1)
        .unwrap();
    assert!(renewed.acquired);
    assert_eq!(renewed.note, "still editing");

    assert!(!client.unlock("file/a", "agent:b").unwrap());
    assert!(client.unlock("file/a", "agent:a").unwrap());
    assert!(!client.unlock("file/a", "agent:a").unwrap());

    assert!(
        client
            .lock("file/a", "agent:a", "again", 1)
            .unwrap()
            .acquired
    );
    std::thread::sleep(Duration::from_millis(1200));
    assert!(
        client
            .lock("file/a", "agent:b", "next", 10)
            .unwrap()
            .acquired
    );
}

#[test]
fn lock_rejects_invalid_input() {
    let mut client = ShortMemoryClient::new("redis+unix:///unused.sock").unwrap();
    let long = "x".repeat(513);
    for (resource, agent) in [
        ("resource", ""),
        ("resource", "agent\nb"),
        ("", "agent:a"),
        ("res\tource", "agent:a"),
        (long.as_str(), "agent:a"),
    ] {
        let lock_error = client.lock(resource, agent, "note", 1).unwrap_err();
        assert!(lock_error.starts_with("INVALID_LOCK: "), "{lock_error}");
        let unlock_error = client.unlock(resource, agent).unwrap_err();
        assert!(unlock_error.starts_with("INVALID_LOCK: "), "{unlock_error}");
    }
}

#[test]
fn a_missing_socket_is_named_in_the_error() {
    let mut client = ShortMemoryClient::new("redis+unix:///no_such_folder/redis.sock").unwrap();
    let error = client.ping().unwrap_err();
    assert!(
        error.starts_with("SHORT_MEMORY_UNAVAILABLE: /no_such_folder/redis.sock: "),
        "{error}"
    );
}
