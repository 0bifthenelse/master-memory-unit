//! Agent reservations stored in Redis with a lifetime.
use super::ShortMemoryClient;

/// Result of one reservation attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockState {
    pub acquired: bool,
    pub holder: String,
    pub note: String,
    pub expires_in_seconds: i64,
}

/// A reservation as another agent sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldLock {
    pub resource: String,
    pub holder: String,
    pub note: String,
    pub expires_in_seconds: i64,
}

const LOCK_SCRIPT: &str = r#"local v = redis.call('GET', KEYS[1])
if not v or string.sub(v, 1, #ARGV[1] + 1) == ARGV[1] .. '\n' then
  redis.call('SET', KEYS[1], ARGV[2], 'EX', ARGV[3])
  return {1, ARGV[2], tonumber(ARGV[3])}
end
return {0, v, redis.call('TTL', KEYS[1])}"#;

const UNLOCK_SCRIPT: &str = r#"local v = redis.call('GET', KEYS[1])
if v and string.sub(v, 1, #ARGV[1] + 1) == ARGV[1] .. '\n' then return redis.call('DEL', KEYS[1]) end
return 0"#;

fn has_control_separator(value: &str) -> bool {
    value.chars().any(|c| matches!(c, '\t' | '\n' | '\r'))
}

fn validate_lock_input(resource: &str, agent: &str) -> Result<(), String> {
    if agent.is_empty() {
        return Err("INVALID_LOCK: agent must not be empty".to_string());
    }
    if has_control_separator(agent) {
        return Err(
            "INVALID_LOCK: agent must not contain tab, line break or carriage return".to_string(),
        );
    }
    if resource.is_empty() {
        return Err("INVALID_LOCK: resource must not be empty".to_string());
    }
    if resource.chars().count() > 512 {
        return Err("INVALID_LOCK: resource must be 512 characters at most".to_string());
    }
    if has_control_separator(resource) {
        return Err(
            "INVALID_LOCK: resource must not contain tab, line break or carriage return"
                .to_string(),
        );
    }
    Ok(())
}

fn holder_and_note(value: &str) -> (&str, &str) {
    value.split_once('\n').unwrap_or((value, ""))
}

impl ShortMemoryClient {
    /// All reservations that have not expired, sorted by resource.
    pub fn held_locks(&mut self) -> Result<Vec<HeldLock>, String> {
        let prefix = super::lock_key("");
        let keys = self.scan_keys(&format!("{prefix}*"))?;
        let mut held = Vec::with_capacity(keys.len());
        for (key, value) in self.get_many(&keys)? {
            let expires_in_seconds: i64 =
                self.run(|connection| redis::cmd("TTL").arg(&key).query(connection))?;
            if expires_in_seconds <= 0 {
                continue;
            }
            let (holder, note) = holder_and_note(&value);
            held.push(HeldLock {
                resource: key[prefix.len()..].to_string(),
                holder: holder.to_string(),
                note: note.to_string(),
                expires_in_seconds,
            });
        }
        Ok(held)
    }

    /// Reserves `resource` for `agent` during `ttl_seconds`. The holder calling again renews it.
    pub fn lock(
        &mut self,
        resource: &str,
        agent: &str,
        note: &str,
        ttl_seconds: u64,
    ) -> Result<LockState, String> {
        validate_lock_input(resource, agent)?;
        let key = super::lock_key(resource);
        let value = format!("{agent}\n{note}");
        let (acquired, current, expires_in_seconds): (i64, String, i64) =
            self.run(|connection| {
                redis::cmd("EVAL")
                    .arg(LOCK_SCRIPT)
                    .arg(1)
                    .arg(&key)
                    .arg(agent)
                    .arg(&value)
                    .arg(ttl_seconds)
                    .query::<(i64, String, i64)>(connection)
            })?;
        let (holder, stored_note) = holder_and_note(&current);
        Ok(LockState {
            acquired: acquired != 0,
            holder: holder.to_string(),
            note: stored_note.to_string(),
            expires_in_seconds,
        })
    }

    /// Releases `resource` when `agent` holds it. Returns true only for the holder.
    pub fn unlock(&mut self, resource: &str, agent: &str) -> Result<bool, String> {
        validate_lock_input(resource, agent)?;
        let key = super::lock_key(resource);
        let released: i64 = self.run(|connection| {
            redis::cmd("EVAL")
                .arg(UNLOCK_SCRIPT)
                .arg(1)
                .arg(&key)
                .arg(agent)
                .query::<i64>(connection)
        })?;
        Ok(released > 0)
    }
}
