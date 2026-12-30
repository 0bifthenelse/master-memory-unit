use mmu_core::{short_key, ShortEntry, ShortEntryType};
use serde_json::{json, Value};
use time::OffsetDateTime;

use crate::{
    arg_str, now_rfc3339, parse_rfc3339_epoch_secs, sanitize_agent, validate_agent, ImcMcpHandler,
    ONLINE_WINDOW_SECS, PRESENCE_NAMESPACE, PRESENCE_STALE_SECS,
};

impl ImcMcpHandler {
    pub(super) fn touch_presence(&mut self, agent: &str, status: &str) -> Result<(), String> {
        let sanitized = sanitize_agent(agent);
        let redis_key = short_key(PRESENCE_NAMESPACE, &sanitized);
        let content = json!({
            "v": 1,
            "agent": agent,
            "status": status,
            "ts": now_rfc3339(),
        })
        .to_string();
        let entry = ShortEntry::new(ShortEntryType::Short, sanitized, agent.to_string(), content);
        self.redis.put(&redis_key, &entry)
    }

    pub(super) fn tool_imc_presence(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let status_raw = args
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("ONLINE");
        let status = match status_raw {
            "ONLINE" | "BUSY" | "AWAY" => status_raw.to_string(),
            _ => return Err("INVALID_STATUS".to_string()),
        };
        self.touch_presence(&agent, &status)?;
        Ok(json!({"agent": agent, "status": status, "last_seen": now_rfc3339()}))
    }

    /// One pass over presence entries: the online agents and the number of presence keys.
    pub(super) fn presence_snapshot(&mut self) -> Result<(Vec<Value>, usize), String> {
        let pattern = short_key(PRESENCE_NAMESPACE, "*");
        let keys = self.redis.scan_keys(&pattern)?;
        let presence_count = keys.len();
        let pairs = self.redis.get_many(&keys)?;
        let now = OffsetDateTime::now_utc().unix_timestamp();

        let mut online: Vec<(String, Value)> = Vec::new();
        let mut stale_keys: Vec<String> = Vec::new();
        for (key, raw) in pairs {
            let Some(entry) = ShortEntry::parse(&raw) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<Value>(&entry.content) else {
                continue;
            };
            let ts = parsed
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or(entry.created_at.as_str());
            let Some(epoch) = parse_rfc3339_epoch_secs(ts) else {
                continue;
            };
            let idle = (now - epoch).max(0);
            if idle > PRESENCE_STALE_SECS {
                stale_keys.push(key);
                continue;
            }
            if idle <= ONLINE_WINDOW_SECS {
                online.push((
                    ts.to_string(),
                    json!({
                        "agent": parsed.get("agent").and_then(Value::as_str).unwrap_or(entry.agent.as_str()),
                        "status": parsed.get("status").and_then(Value::as_str).unwrap_or("ONLINE"),
                        "last_seen": ts,
                        "idle_seconds": idle,
                    }),
                ));
            }
        }
        for key in stale_keys {
            let _ = self.redis.delete(&key);
        }
        online.sort_by(|a, b| b.0.cmp(&a.0));
        let entries: Vec<Value> = online.into_iter().map(|(_, value)| value).collect();
        Ok((entries, presence_count))
    }

    pub(super) fn tool_imc_online(&mut self) -> Result<Value, String> {
        let (entries, _) = self.presence_snapshot()?;
        let count = entries.len();
        Ok(json!({"online": entries, "count": count}))
    }
}
