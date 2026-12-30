//! Who works now, in which room, on what, and whether the process of that agent still runs.
use mmu_core::{is_owner_gone, owner_line, short_key, ShortEntry, ShortEntryType};
use serde_json::{json, Value};
use time::OffsetDateTime;

use crate::{
    arg_str, now_rfc3339, parse_rfc3339_epoch_secs, sanitize_agent, validate_agent, ImcMcpHandler,
    ONLINE_WINDOW_SECS, PRESENCE_NAMESPACE, PRESENCE_TTL_SECONDS,
};

/// One stored presence. `room`, `task`, `parent` and `owner` are missing when an older server wrote it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Presence {
    pub(crate) agent: String,
    pub(crate) status: String,
    pub(crate) ts: String,
    pub(crate) room: Option<String>,
    pub(crate) task: Option<String>,
    pub(crate) parent: Option<String>,
    owner: Option<String>,
}

/// Fields that a call names. The others keep their stored value.
#[derive(Debug, Default)]
pub(crate) struct PresenceChange {
    pub(crate) status: Option<String>,
    pub(crate) room: Option<String>,
    pub(crate) task: Option<String>,
    pub(crate) parent: Option<String>,
}

impl Presence {
    fn parse(raw: &str) -> Option<Self> {
        let entry = ShortEntry::parse(raw)?;
        let content: Value = serde_json::from_str(&entry.content).ok()?;
        let field = |name: &str| content.get(name).and_then(Value::as_str).map(String::from);
        Some(Presence {
            agent: field("agent").unwrap_or(entry.agent),
            status: field("status").unwrap_or_else(|| "ONLINE".to_string()),
            ts: field("ts").unwrap_or(entry.created_at),
            room: field("room"),
            task: field("task"),
            parent: field("parent"),
            owner: field("owner"),
        })
    }

    /// Seconds since the last call of this agent. `None` for a damaged time.
    pub(crate) fn idle_seconds(&self) -> Option<i64> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        Some((now - parse_rfc3339_epoch_secs(&self.ts)?).max(0))
    }

    /// False when its process ended or its lifetime is over. Entries of older servers have no lifetime.
    pub(crate) fn is_present(&self) -> bool {
        let is_recent = self
            .idle_seconds()
            .is_some_and(|idle| idle <= PRESENCE_TTL_SECONDS as i64);
        is_recent && !self.owner.as_deref().is_some_and(is_owner_gone)
    }

    /// True while a different process that still runs used this name in the last `window_seconds`.
    pub(crate) fn is_used_elsewhere(&self, window_seconds: i64) -> bool {
        self.owner.is_some()
            && self.owner.as_deref() != owner_line()
            && self.is_present()
            && self
                .idle_seconds()
                .is_some_and(|idle| idle < window_seconds)
    }
}

fn presence_key(agent: &str) -> String {
    short_key(PRESENCE_NAMESPACE, &sanitize_agent(agent))
}

impl ImcMcpHandler {
    pub(crate) fn read_presence(&mut self, agent: &str) -> Result<Option<Presence>, String> {
        let raw = self.redis.read_text(&presence_key(agent))?;
        Ok(raw.and_then(|raw| Presence::parse(&raw)))
    }

    pub(crate) fn read_presences(&mut self) -> Result<Vec<Presence>, String> {
        let keys = self.redis.scan_keys(&short_key(PRESENCE_NAMESPACE, "*"))?;
        let pairs = self.redis.get_many(&keys)?;
        Ok(pairs
            .iter()
            .filter_map(|(_, raw)| Presence::parse(raw))
            .collect())
    }

    pub(crate) fn delete_presence(&mut self, agent: &str) -> Result<(), String> {
        self.redis.delete(&presence_key(agent))?;
        Ok(())
    }

    /// Reports `agent` as active and keeps what it told before.
    pub(crate) fn touch_presence(&mut self, agent: &str) -> Result<(), String> {
        self.change_presence(agent, PresenceChange::default())?;
        Ok(())
    }

    pub(crate) fn change_presence(
        &mut self,
        agent: &str,
        change: PresenceChange,
    ) -> Result<Presence, String> {
        // Another agent can have the same key, because the key has no `:` and is cut.
        let before = self
            .read_presence(agent)?
            .filter(|presence| presence.agent == agent)
            .unwrap_or_default();
        let kept = Some(before.status).filter(|status| !status.is_empty());
        let presence = Presence {
            agent: agent.to_string(),
            status: change
                .status
                .or(kept)
                .unwrap_or_else(|| "ONLINE".to_string()),
            ts: now_rfc3339(),
            room: change.room.or(before.room),
            task: change.task.or(before.task),
            parent: change.parent.or(before.parent),
            owner: owner_line().map(String::from),
        };
        let mut content = json!({
            "v": 1,
            "agent": presence.agent,
            "status": presence.status,
            "ts": presence.ts,
        });
        for (name, value) in [
            ("room", &presence.room),
            ("task", &presence.task),
            ("parent", &presence.parent),
            ("owner", &presence.owner),
        ] {
            if let Some(value) = value {
                content[name] = json!(value);
            }
        }
        let mut entry = ShortEntry::new(
            ShortEntryType::Short,
            sanitize_agent(agent),
            agent.to_string(),
            content.to_string(),
        );
        entry.ttl_seconds = Some(PRESENCE_TTL_SECONDS);
        self.redis.put(&presence_key(agent), &entry)?;
        Ok(presence)
    }

    pub(super) fn tool_imc_presence(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let status = match args.get("status").and_then(Value::as_str) {
            Some(status) => Some(validate_status(status)?),
            None => None,
        };
        let change = PresenceChange {
            status,
            ..PresenceChange::default()
        };
        let presence = self.change_presence(&agent, change)?;
        Ok(json!({"agent": agent, "status": presence.status, "last_seen": presence.ts}))
    }

    /// The agents of the last 60 seconds, newest first, and the number of all presence entries.
    pub(super) fn online_agents(&mut self) -> Result<(Vec<Value>, usize), String> {
        let presences = self.read_presences()?;
        let count = presences.len();
        let mut online: Vec<(i64, Presence)> = presences
            .into_iter()
            .filter_map(|presence| Some((presence.idle_seconds()?, presence)))
            .filter(|(idle, _)| *idle <= ONLINE_WINDOW_SECS)
            .collect();
        online.sort_by(|a, b| b.1.ts.cmp(&a.1.ts));
        let rows = online
            .into_iter()
            .map(|(idle, presence)| {
                json!({
                    "agent": presence.agent,
                    "status": presence.status,
                    "last_seen": presence.ts,
                    "idle_seconds": idle,
                })
            })
            .collect();
        Ok((rows, count))
    }

    pub(super) fn tool_imc_online(&mut self) -> Result<Value, String> {
        let (online, _) = self.online_agents()?;
        Ok(json!({"count": online.len(), "online": online}))
    }
}

pub(crate) fn validate_status(status: &str) -> Result<String, String> {
    match status {
        "ONLINE" | "BUSY" | "AWAY" => Ok(status.to_string()),
        _ => Err("INVALID_STATUS".to_string()),
    }
}
