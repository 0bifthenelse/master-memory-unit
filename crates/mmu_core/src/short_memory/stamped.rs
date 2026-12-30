//! Messages with ids that never go back, compare-and-set values, and marks that only rise. All parts run
//! inside Redis, so processes with different clocks agree on one order.
use super::{meta_key, ShortEntry, ShortMemoryClient};

/// Holds the stamp of the newest message, in milliseconds.
const CLOCK: &str = "IMC_CLOCK";

const ADD_SCRIPT: &str = r#"local time = redis.call('TIME')
local now = tonumber(time[1]) * 1000 + math.floor(tonumber(time[2]) / 1000)
local last = tonumber(redis.call('GET', KEYS[1]) or '0')
if now <= last then now = last + 1 end
local stamp = string.format('%.0f', now)
redis.call('SET', KEYS[1], stamp)
local id = stamp .. ARGV[1]
redis.call('SET', ARGV[2] .. id, ARGV[3] .. id .. ARGV[4], 'EX', ARGV[5])
return id"#;

const SWAP_SCRIPT: &str = r#"local v = redis.call('GET', KEYS[1])
if (v or '') ~= ARGV[1] then return 0 end
redis.call('SET', KEYS[1], ARGV[2], 'EX', ARGV[3])
return 1"#;

const RAISE_SCRIPT: &str = r#"local v = tonumber(redis.call('GET', KEYS[1]) or '-1')
if v < tonumber(ARGV[1]) then
  redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2])
else
  redis.call('EXPIRE', KEYS[1], ARGV[2])
end"#;

impl ShortMemoryClient {
    /// Stamp of the newest message. 0 before the first one.
    pub fn message_clock(&mut self) -> Result<u64, String> {
        Ok(self.read_number(&meta_key(CLOCK))?.unwrap_or(0))
    }

    /// Stores `entry` at `key_prefix` plus a new id and returns the id: a stamp above all earlier ones,
    /// then `id_suffix`. The entry names itself `entry_key_prefix` plus the id.
    pub fn add_stamped(
        &mut self,
        key_prefix: &str,
        entry_key_prefix: &str,
        id_suffix: &str,
        mut entry: ShortEntry,
        ttl_seconds: u64,
    ) -> Result<String, String> {
        entry.key.clear();
        entry.ttl_seconds = Some(ttl_seconds);
        let serialized = entry.serialize();
        // The empty name leaves two tabs behind the type. The id goes between them.
        let (kind, rest) = serialized.split_once('\t').unwrap_or_default();
        let head = format!("{kind}\t{entry_key_prefix}");
        self.run(|connection| {
            redis::cmd("EVAL")
                .arg(ADD_SCRIPT)
                .arg(1)
                .arg(meta_key(CLOCK))
                .arg(id_suffix)
                .arg(key_prefix)
                .arg(&head)
                .arg(rest)
                .arg(ttl_seconds)
                .query(connection)
        })
    }

    /// All keys for `pattern` at one moment. `scan_keys` can miss a key that comes in meanwhile, so
    /// message readers use this one.
    pub fn list_keys(&mut self, pattern: &str) -> Result<Vec<String>, String> {
        self.run(|connection| redis::cmd("KEYS").arg(pattern).query(connection))
    }

    pub fn read_text(&mut self, key: &str) -> Result<Option<String>, String> {
        self.run(|connection| redis::cmd("GET").arg(key).query(connection))
    }

    pub fn read_number(&mut self, key: &str) -> Result<Option<u64>, String> {
        Ok(self.read_text(key)?.and_then(|raw| raw.parse().ok()))
    }

    /// The next number of a counter. The first one is 1.
    pub fn next_number(&mut self, key: &str) -> Result<u64, String> {
        self.run(|connection| redis::cmd("INCR").arg(key).query(connection))
    }

    /// Replaces the text at `key` when it is still `expected`; an empty text stands for a missing key.
    /// False when another writer was first.
    pub fn swap_text(
        &mut self,
        key: &str,
        expected: &str,
        new: &str,
        ttl_seconds: u64,
    ) -> Result<bool, String> {
        let swapped: i64 = self.run(|connection| {
            redis::cmd("EVAL")
                .arg(SWAP_SCRIPT)
                .arg(1)
                .arg(key)
                .arg(expected)
                .arg(new)
                .arg(ttl_seconds)
                .query(connection)
        })?;
        Ok(swapped == 1)
    }

    /// Sets the number at `key` unless it is already higher, and renews its lifetime.
    pub fn raise_number(&mut self, key: &str, value: u64, ttl_seconds: u64) -> Result<(), String> {
        self.run(|connection| {
            redis::cmd("EVAL")
                .arg(RAISE_SCRIPT)
                .arg(1)
                .arg(key)
                .arg(value)
                .arg(ttl_seconds)
                .query(connection)
        })
    }
}
