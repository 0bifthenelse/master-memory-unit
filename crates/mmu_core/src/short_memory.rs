use crate::record::now_rfc3339;
use redis::{Commands, RedisError};

pub mod dedicated;
pub mod locks;
mod stamped;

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

/// Fields of the first line of a stored entry, borrowed from the raw value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortEntryHeader<'a> {
    pub entry_type: ShortEntryType,
    pub key: &'a str,
    pub created_at: &'a str,
    pub last_access: &'a str,
    pub agent: &'a str,
    pub fingerprint: &'a str,
    pub token_estimate: u64,
    pub bytes: u64,
    pub ttl_seconds: Option<u64>,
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

    /// Reads the first line of a stored entry without its content.
    pub fn parse_header(raw: &str) -> Option<ShortEntryHeader<'_>> {
        let (header, _) = raw.split_once('\n')?;
        let fields: Vec<&str> = header.splitn(9, '\t').collect();
        if fields.len() != 9 {
            return None;
        }
        Some(ShortEntryHeader {
            entry_type: ShortEntryType::parse(fields[0])?,
            key: fields[1],
            created_at: fields[2],
            last_access: fields[3],
            agent: fields[4],
            fingerprint: fields[5],
            token_estimate: fields[6].parse().ok()?,
            bytes: fields[7].parse().ok()?,
            ttl_seconds: if fields[8].is_empty() {
                None
            } else {
                fields[8].parse().ok()
            },
        })
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let header = Self::parse_header(raw)?;
        let (_, content) = raw.split_once('\n')?;
        Some(ShortEntry {
            entry_type: header.entry_type,
            key: header.key.to_string(),
            created_at: header.created_at.to_string(),
            last_access: header.last_access.to_string(),
            agent: header.agent.to_string(),
            fingerprint: header.fingerprint.to_string(),
            token_estimate: header.token_estimate,
            bytes: header.bytes,
            ttl_seconds: header.ttl_seconds,
            content: content.to_string(),
        })
    }
}

/// Client of the private master-short-memory-unit Redis instance. It connects on
/// the first command and connects again once after a lost connection. Not
/// authoritative: values here are always reconstructible or explicitly
/// promoted from master-memory-unit.
pub struct ShortMemoryClient {
    addr: String,
    connection: Option<redis::Connection>,
}

fn config_value(
    connection: &mut redis::Connection,
    key: &str,
) -> redis::RedisResult<Option<String>> {
    let values: Vec<String> = redis::cmd("CONFIG").arg("GET").arg(key).query(connection)?;
    Ok(values
        .as_chunks::<2>()
        .0
        .iter()
        .find(|pair| pair[0] == key)
        .map(|pair| pair[1].clone()))
}

fn is_disconnect(error: &RedisError) -> bool {
    error.is_io_error() || error.is_connection_dropped() || error.is_connection_refusal()
}

fn unavailable_error(socket: &str, error: &RedisError) -> String {
    format!("SHORT_MEMORY_UNAVAILABLE: {socket}: {error}")
}

impl ShortMemoryClient {
    /// Client for `addr`, checked as a Unix socket address and not yet connected.
    pub fn new(addr: &str) -> Result<Self, String> {
        dedicated::dedicated_socket(addr)?;
        Ok(ShortMemoryClient {
            addr: addr.to_string(),
            connection: None,
        })
    }

    fn socket(&self) -> &str {
        self.addr.strip_prefix("redis+unix://").unwrap_or_default()
    }

    fn command_error(&self, error: RedisError) -> String {
        if is_disconnect(&error) {
            unavailable_error(self.socket(), &error)
        } else {
            error.to_string()
        }
    }

    fn connect(&self) -> Result<redis::Connection, String> {
        let socket = self.socket();
        let client = redis::Client::open(self.addr.as_str())
            .map_err(|error| unavailable_error(socket, &error))?;
        let mut connection = client
            .get_connection()
            .map_err(|error| unavailable_error(socket, &error))?;
        for (key, expected) in [("port", "0"), ("databases", "1"), ("unixsocket", socket)] {
            let found = config_value(&mut connection, key)
                .map_err(|error| unavailable_error(socket, &error))?;
            if found.as_deref() != Some(expected) {
                return Err(format!(
                    "DEDICATED_REDIS_REQUIRED: {key} is {}, expected {expected}",
                    found.as_deref().unwrap_or("not set")
                ));
            }
        }
        Ok(connection)
    }

    fn run<T>(
        &mut self,
        mut command: impl FnMut(&mut redis::Connection) -> redis::RedisResult<T>,
    ) -> Result<T, String> {
        if let Some(connection) = self.connection.as_mut() {
            match command(connection) {
                Err(error) if is_disconnect(&error) => self.connection = None,
                result => return result.map_err(|error| error.to_string()),
            }
        }
        let connection = self.connect()?;
        command(self.connection.insert(connection)).map_err(|error| self.command_error(error))
    }

    pub fn ping(&mut self) -> Result<String, String> {
        self.run(|connection| redis::cmd("PING").query::<String>(connection))
    }

    pub fn put(&mut self, redis_key: &str, entry: &ShortEntry) -> Result<(), String> {
        let serialized = entry.serialize();
        self.run(|connection| -> redis::RedisResult<()> {
            match entry.ttl_seconds {
                Some(ttl) => connection.set_ex(redis_key, &serialized, ttl),
                None => connection.set(redis_key, &serialized),
            }
        })
    }

    pub fn get(&mut self, redis_key: &str) -> Result<Option<ShortEntry>, String> {
        let raw = self.run(|connection| {
            redis::cmd("GET")
                .arg(redis_key)
                .query::<Option<String>>(connection)
        })?;
        Ok(raw.and_then(|r| ShortEntry::parse(&r)))
    }

    pub fn delete(&mut self, redis_key: &str) -> Result<bool, String> {
        let removed =
            self.run(|connection| -> redis::RedisResult<i64> { connection.del(redis_key) })?;
        Ok(removed > 0)
    }

    /// Deletes all `keys` in one command.
    pub fn delete_many(&mut self, keys: &[String]) -> Result<(), String> {
        if keys.is_empty() {
            return Ok(());
        }
        self.run(|connection| redis::cmd("DEL").arg(keys).query::<i64>(connection))?;
        Ok(())
    }

    /// Starts the lifetime of `redis_key` again without writing its value.
    pub fn renew(&mut self, redis_key: &str, ttl_seconds: u64) -> Result<(), String> {
        self.run(|connection| {
            redis::cmd("EXPIRE")
                .arg(redis_key)
                .arg(ttl_seconds)
                .query::<i64>(connection)
        })?;
        Ok(())
    }

    /// Reads raw values for `keys` in batches of 256; missing keys are skipped.
    pub fn get_many(&mut self, keys: &[String]) -> Result<Vec<(String, String)>, String> {
        let mut pairs = Vec::with_capacity(keys.len());
        for chunk in keys.chunks(256) {
            let values: Vec<Option<String>> =
                self.run(|connection| redis::cmd("MGET").arg(chunk).query(connection))?;
            for (key, value) in chunk.iter().zip(values) {
                if let Some(raw) = value {
                    pairs.push((key.clone(), raw));
                }
            }
        }
        Ok(pairs)
    }

    /// Explicit oldest-first cleanup: scans keys matching `pattern`, reads each
    /// entry's CREATED_AT, and deletes the oldest entries until at most
    /// `keep_count` remain. Returns the keys that were removed, oldest first.
    pub fn cleanup_oldest_first(
        &mut self,
        pattern: &str,
        keep_count: usize,
    ) -> Result<Vec<String>, String> {
        let keys = self.scan_keys(pattern)?;
        if keys.len() <= keep_count {
            return Ok(Vec::new());
        }
        let pairs = self.get_many(&keys)?;

        let mut dated: Vec<(String, String)> = Vec::with_capacity(pairs.len());
        for (key, raw) in pairs {
            if let Some(header) = ShortEntry::parse_header(&raw) {
                dated.push((key, header.created_at.to_string()));
            }
        }
        dated.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let removable = dated.len().saturating_sub(keep_count);
        let removed: Vec<String> = dated
            .into_iter()
            .take(removable)
            .map(|(key, _)| key)
            .collect();
        self.delete_many(&removed)?;
        Ok(removed)
    }

    pub fn scan_keys(&mut self, pattern: &str) -> Result<Vec<String>, String> {
        self.run(|connection| -> redis::RedisResult<Vec<String>> {
            let mut scan = redis::cmd("SCAN");
            scan.cursor_arg(0)
                .arg("MATCH")
                .arg(pattern)
                .arg("COUNT")
                .arg(1000);
            let mut keys: Vec<String> = scan.iter(connection)?.collect();
            keys.sort();
            keys.dedup();
            Ok(keys)
        })
    }

    pub fn memory_stats(&mut self) -> Result<ShortMemoryStats, String> {
        let info = self.run(|connection| redis::cmd("INFO").query::<String>(connection))?;
        Ok(ShortMemoryStats::from_info(&info))
    }

    /// Number of keys in the whole Redis database.
    pub fn dbsize(&mut self) -> Result<u64, String> {
        let count = self.run(|connection| redis::cmd("DBSIZE").query::<i64>(connection))?;
        Ok(count.max(0) as u64)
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
mod tests;
