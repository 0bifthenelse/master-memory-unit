use crate::record::now_rfc3339;
use redis::{Commands, RedisError};

pub mod dedicated;

pub const KEY_VERSION: &str = "V1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortEntryType {
    Short,
    Pack,
    Session,
    Result,
    Lock,
    Meta,
}

impl ShortEntryType {
    fn as_str(&self) -> &'static str {
        match self {
            ShortEntryType::Short => "SHORT",
            ShortEntryType::Pack => "PACK",
            ShortEntryType::Session => "SESSION",
            ShortEntryType::Result => "RESULT",
            ShortEntryType::Lock => "LOCK",
            ShortEntryType::Meta => "META",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "SHORT" => Some(ShortEntryType::Short),
            "PACK" => Some(ShortEntryType::Pack),
            "SESSION" => Some(ShortEntryType::Session),
            "RESULT" => Some(ShortEntryType::Result),
            "LOCK" => Some(ShortEntryType::Lock),
            "META" => Some(ShortEntryType::Meta),
            _ => None,
        }
    }
}

pub fn short_key(namespace: &str, key: &str) -> String {
    format!("MMU:{KEY_VERSION}:SHORT:{namespace}:{key}")
}

pub fn pack_key(fingerprint: &str) -> String {
    format!("MMU:{KEY_VERSION}:PACK:{fingerprint}")
}

pub fn session_key(session: &str) -> String {
    format!("MMU:{KEY_VERSION}:SESSION:{session}")
}

pub fn result_key(fingerprint: &str) -> String {
    format!("MMU:{KEY_VERSION}:RESULT:{fingerprint}")
}

pub fn lock_key(resource: &str) -> String {
    format!("MMU:{KEY_VERSION}:LOCK:{resource}")
}

pub fn meta_key(key: &str) -> String {
    format!("MMU:{KEY_VERSION}:META:{key}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortEntry {
    pub entry_type: ShortEntryType,
    pub key: String,
    pub created_at: String,
    pub last_access: String,
    pub agent: String,
    pub fingerprint: String,
    pub token_estimate: u64,
    pub bytes: u64,
    pub ttl_seconds: Option<u64>,
    pub content: String,
}

impl ShortEntry {
    pub fn new(entry_type: ShortEntryType, key: String, agent: String, content: String) -> Self {
        let timestamp = now_rfc3339();
        let bytes = content.len() as u64;
        let token_estimate = bytes.div_ceil(4);
        ShortEntry {
            entry_type,
            key,
            created_at: timestamp.clone(),
            last_access: timestamp,
            agent,
            fingerprint: String::new(),
            token_estimate,
            bytes,
            ttl_seconds: None,
            content,
        }
    }

    pub fn touch_access(&mut self) {
        self.last_access = now_rfc3339();
    }

    pub fn serialize(&self) -> String {
        format!(
            "{type}\t{key}\t{created}\t{last_access}\t{agent}\t{fingerprint}\t{tokens}\t{bytes}\t{ttl}\n{content}",
            type = self.entry_type.as_str(),
            key = self.key,
            created = self.created_at,
            last_access = self.last_access,
            agent = self.agent,
            fingerprint = self.fingerprint,
            tokens = self.token_estimate,
            bytes = self.bytes,
            ttl = self.ttl_seconds.map(|t| t.to_string()).unwrap_or_default(),
            content = self.content,
        )
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (header, content) = raw.split_once('\n')?;
        let fields: Vec<&str> = header.splitn(9, '\t').collect();
        if fields.len() != 9 {
            return None;
        }
        Some(ShortEntry {
            entry_type: ShortEntryType::parse(fields[0])?,
            key: fields[1].to_string(),
            created_at: fields[2].to_string(),
            last_access: fields[3].to_string(),
            agent: fields[4].to_string(),
            fingerprint: fields[5].to_string(),
            token_estimate: fields[6].parse().ok()?,
            bytes: fields[7].parse().ok()?,
            ttl_seconds: if fields[8].is_empty() {
                None
            } else {
                fields[8].parse().ok()
            },
            content: content.to_string(),
        })
    }
}

/// Thin synchronous client over the dedicated master-short-memory-unit
/// Redis instance. Not authoritative: values here are always reconstructible
/// or explicitly promoted from master-memory-unit.
pub struct ShortMemoryClient {
    connection: redis::Connection,
}

impl ShortMemoryClient {
    pub fn open(addr: &str) -> Result<Self, RedisError> {
        let client = redis::Client::open(addr)?;
        let connection = client.get_connection()?;
        Ok(ShortMemoryClient { connection })
    }

    pub fn ping(&mut self) -> Result<String, RedisError> {
        redis::cmd("PING").query(&mut self.connection)
    }

    pub fn config_get(&mut self, key: &str) -> Result<Option<String>, RedisError> {
        let values: Vec<String> = redis::cmd("CONFIG")
            .arg("GET")
            .arg(key)
            .query(&mut self.connection)?;
        Ok(values
            .as_chunks::<2>()
            .0
            .iter()
            .find(|pair| pair[0] == key)
            .map(|pair| pair[1].clone()))
    }

    pub fn put(&mut self, redis_key: &str, entry: &ShortEntry) -> Result<(), RedisError> {
        match entry.ttl_seconds {
            Some(ttl) => self.connection.set_ex(redis_key, entry.serialize(), ttl),
            None => self.connection.set(redis_key, entry.serialize()),
        }
    }

    pub fn get(&mut self, redis_key: &str) -> Result<Option<ShortEntry>, RedisError> {
        let raw: Option<String> = self.connection.get(redis_key)?;
        Ok(raw.and_then(|r| ShortEntry::parse(&r)))
    }

    pub fn delete(&mut self, redis_key: &str) -> Result<bool, RedisError> {
        let removed: i64 = self.connection.del(redis_key)?;
        Ok(removed > 0)
    }

    pub fn exists(&mut self, redis_key: &str) -> Result<bool, RedisError> {
        self.connection.exists(redis_key)
    }

    /// Explicit oldest-first cleanup: scans keys matching `pattern`, parses
    /// each entry's CREATED_AT, and deletes the oldest entries until at most
    /// `keep_count` remain. Returns the keys that were removed.
    pub fn cleanup_oldest_first(
        &mut self,
        pattern: &str,
        keep_count: usize,
    ) -> Result<Vec<String>, RedisError> {
        let keys: Vec<String> = self.connection.scan_match(pattern)?.collect();

        let mut dated: Vec<(String, String)> = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = self.get(&key)? {
                dated.push((key, entry.created_at));
            }
        }
        dated.sort_by(|a, b| a.1.cmp(&b.1));

        let removable = dated.len().saturating_sub(keep_count);
        let mut removed = Vec::with_capacity(removable);
        for (key, _) in dated.into_iter().take(removable) {
            self.delete(&key)?;
            removed.push(key);
        }
        Ok(removed)
    }

    pub fn scan_keys(&mut self, pattern: &str) -> Result<Vec<String>, RedisError> {
        let iter: redis::Iter<'_, String> = self.connection.scan_match(pattern)?;
        Ok(iter.collect())
    }

    pub fn memory_stats(&mut self) -> Result<ShortMemoryStats, RedisError> {
        let info: String = redis::cmd("INFO").query(&mut self.connection)?;
        Ok(ShortMemoryStats::from_info(&info))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortMemoryStats {
    pub used_memory_bytes: Option<u64>,
    pub maxmemory_bytes: Option<u64>,
    pub maxmemory_policy: Option<String>,
    pub evicted_keys: Option<u64>,
    pub connected_clients: Option<u64>,
}

impl ShortMemoryStats {
    fn from_info(info: &str) -> Self {
        let mut stats = ShortMemoryStats::default();
        for line in info.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            match key {
                "used_memory" => stats.used_memory_bytes = value.trim().parse().ok(),
                "maxmemory" => stats.maxmemory_bytes = value.trim().parse().ok(),
                "maxmemory_policy" => stats.maxmemory_policy = Some(value.trim().to_string()),
                "evicted_keys" => stats.evicted_keys = value.trim().parse().ok(),
                "connected_clients" => stats.connected_clients = value.trim().parse().ok(),
                _ => {}
            }
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    struct TestRedis {
        child: Child,
        dir: std::path::PathBuf,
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
            // never collide with another concurrently-running test's
            // instance the way a guessed or even OS-assigned-then-dropped
            // TCP port can (a prior port-based version of this fixture hit
            // exactly that race: a freed ephemeral port could be re-handed
            // to a second concurrent test before the first test's
            // redis-server finished binding it. The readiness check could pass
            // against the wrong instance because it only verifies that some server answers.
            // This also matches the production Redis config (config/redis.conf), which is
            // unix-socket-only.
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

            let child = Command::new("redis-server")
                .arg(&config_path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("redis-server must be installed to run short_memory live tests");

            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if UnixStream::connect(&socket_path).is_ok() {
                    break;
                }
                if Instant::now() > deadline {
                    panic!(
                        "redis-server did not become ready on socket {}",
                        socket_path.display()
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }

            TestRedis {
                child,
                dir,
                addr: format!("redis+unix://{}", socket_path.display()),
            }
        }
    }

    impl Drop for TestRedis {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    #[test]
    fn live_put_then_get_round_trips() {
        let server = TestRedis::start();
        let mut client = ShortMemoryClient::open(&server.addr).unwrap();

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
    fn live_delete_and_exists() {
        let server = TestRedis::start();
        let mut client = ShortMemoryClient::open(&server.addr).unwrap();

        let entry = ShortEntry::new(
            ShortEntryType::Meta,
            "k".to_string(),
            "agent:pi".to_string(),
            "c".to_string(),
        );
        let key = meta_key("k");
        client.put(&key, &entry).unwrap();
        assert!(client.exists(&key).unwrap());

        assert!(client.delete(&key).unwrap());
        assert!(!client.exists(&key).unwrap());
        assert!(client.get(&key).unwrap().is_none());
    }

    #[test]
    fn live_ttl_entry_expires() {
        let server = TestRedis::start();
        let mut client = ShortMemoryClient::open(&server.addr).unwrap();

        let mut entry = ShortEntry::new(
            ShortEntryType::Result,
            "r1".to_string(),
            "agent:pi".to_string(),
            "temporary".to_string(),
        );
        entry.ttl_seconds = Some(1);
        let key = result_key("r1");
        client.put(&key, &entry).unwrap();
        assert!(client.exists(&key).unwrap());

        std::thread::sleep(Duration::from_millis(1200));
        assert!(!client.exists(&key).unwrap());
    }

    #[test]
    fn live_cleanup_oldest_first_keeps_only_newest_entries() {
        let server = TestRedis::start();
        let mut client = ShortMemoryClient::open(&server.addr).unwrap();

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

        assert!(!client.exists(&short_key("cleanup", "0")).unwrap());
        assert!(!client.exists(&short_key("cleanup", "1")).unwrap());
        assert!(!client.exists(&short_key("cleanup", "2")).unwrap());
        assert!(client.exists(&short_key("cleanup", "3")).unwrap());
        assert!(client.exists(&short_key("cleanup", "4")).unwrap());
    }

    #[test]
    fn live_scan_keys_and_memory_stats() {
        let server = TestRedis::start();
        let mut client = ShortMemoryClient::open(&server.addr).unwrap();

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

        let stats = client.memory_stats().unwrap();
        assert!(stats.used_memory_bytes.is_some());
        assert_eq!(stats.maxmemory_policy.as_deref(), Some("allkeys-lru"));
    }

    #[test]
    fn live_client_queries_identity_configuration() {
        let server = TestRedis::start();
        let mut client = ShortMemoryClient::open(&server.addr).unwrap();
        assert_eq!(client.ping().unwrap(), "PONG");
        assert_eq!(client.config_get("port").unwrap().as_deref(), Some("0"));
        assert_eq!(
            client.config_get("databases").unwrap().as_deref(),
            Some("1")
        );
        assert_eq!(
            client.config_get("unixsocket").unwrap().as_deref(),
            Some(server.addr.strip_prefix("redis+unix://").unwrap())
        );
    }

    #[test]
    fn live_unix_socket_instances_do_not_share_keys() {
        let first = TestRedis::start();
        let second = TestRedis::start();
        let mut first_client = ShortMemoryClient::open(&first.addr).unwrap();
        let mut second_client = ShortMemoryClient::open(&second.addr).unwrap();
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
}
