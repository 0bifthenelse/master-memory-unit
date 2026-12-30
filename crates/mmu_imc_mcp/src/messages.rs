use mmu_core::{short_key, ShortEntry, ShortEntryType};
use serde_json::{json, Value};

use crate::{
    arg_str, dm_view, make_message_id, now_rfc3339, sanitize_agent, validate_agent, validate_text,
    validate_topic, ImcMcpHandler, BOARD_CAP, BOARD_NAMESPACE, DM_CAP, DM_NAMESPACE,
};

fn escape_glob(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for c in raw.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

fn parse_entries(pairs: Vec<(String, String)>) -> Vec<(String, ShortEntry, Value)> {
    let mut out = Vec::with_capacity(pairs.len());
    for (key, raw) in pairs {
        let Some(entry) = ShortEntry::parse(&raw) else {
            continue;
        };
        if let Ok(parsed) = serde_json::from_str::<Value>(&entry.content) {
            out.push((key, entry, parsed));
        }
    }
    out
}

impl ImcMcpHandler {
    pub(super) fn scan_pattern_entries(
        &mut self,
        pattern: &str,
    ) -> Result<Vec<(String, ShortEntry, Value)>, String> {
        let keys = self.redis.scan_keys(pattern)?;
        let pairs = self.redis.get_many(&keys)?;
        Ok(parse_entries(pairs))
    }

    pub(super) fn scan_board_entries(
        &mut self,
    ) -> Result<Vec<(String, ShortEntry, Value)>, String> {
        let pattern = short_key(BOARD_NAMESPACE, "*");
        self.scan_pattern_entries(&pattern)
    }

    pub(super) fn scan_dm_entries(&mut self) -> Result<Vec<(String, ShortEntry, Value)>, String> {
        let pattern = short_key(DM_NAMESPACE, "*");
        self.scan_pattern_entries(&pattern)
    }

    pub(super) fn tool_imc_post(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let text = validate_text(&arg_str(args, "text")?)?;
        let topic = validate_topic(args.get("topic").and_then(Value::as_str));

        let message_id = make_message_id(&agent);
        let content = json!({
            "v": 1,
            "chan": "board",
            "from": agent,
            "topic": topic,
            "ts": now_rfc3339(),
            "text": text,
        })
        .to_string();

        let redis_key = short_key(BOARD_NAMESPACE, &message_id);
        let entry = ShortEntry::new(
            ShortEntryType::Short,
            message_id.clone(),
            agent.clone(),
            content,
        );
        self.redis.put(&redis_key, &entry)?;
        self.touch_presence(&agent, "ONLINE")?;
        self.redis
            .cleanup_oldest_first(&short_key(BOARD_NAMESPACE, "*"), BOARD_CAP)?;

        Ok(json!({
            "message_id": message_id,
            "redis_key": redis_key,
            "stm_namespace": BOARD_NAMESPACE,
            "stm_key": message_id,
            "created_at": entry.created_at,
        }))
    }

    pub(super) fn tool_imc_board(&mut self, args: &Value) -> Result<Value, String> {
        if let Some(agent) = args.get("agent").and_then(Value::as_str) {
            let trimmed = agent.trim();
            if !trimmed.is_empty() {
                self.touch_presence(trimmed, "ONLINE")?;
            }
        }
        let limit = (args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize).min(50);
        let cursor = args.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize;

        let mut rows = self.scan_board_entries()?;
        rows.sort_by(|a, b| {
            b.1.created_at
                .cmp(&a.1.created_at)
                .then_with(|| b.0.cmp(&a.0))
        });

        let messages: Vec<Value> = rows
            .into_iter()
            .skip(cursor)
            .take(limit)
            .map(|(key, entry, parsed)| {
                let id = key.rsplit(':').next().unwrap_or("").to_string();
                json!({
                    "id": id,
                    "agent": parsed.get("from").and_then(Value::as_str).unwrap_or(entry.agent.as_str()),
                    "topic": parsed.get("topic").and_then(Value::as_str).unwrap_or("GENERAL"),
                    "text": parsed.get("text").and_then(Value::as_str).unwrap_or(""),
                    "created_at": entry.created_at,
                })
            })
            .collect();

        Ok(json!({"messages": messages, "count": messages.len()}))
    }

    pub(super) fn tool_imc_dm(&mut self, args: &Value) -> Result<Value, String> {
        let from = validate_agent(&arg_str(args, "from")?)?;
        let to = validate_agent(&arg_str(args, "to")?)?;
        let text = validate_text(&arg_str(args, "text")?)?;

        let message_id = make_message_id(&from);
        let content = json!({
            "v": 1,
            "chan": "dm",
            "from": from,
            "to": to,
            "ts": now_rfc3339(),
            "text": text,
        })
        .to_string();

        let dm_key = format!("{}:{}", sanitize_agent(&to), message_id);
        let redis_key = short_key(DM_NAMESPACE, &dm_key);
        let entry = ShortEntry::new(ShortEntryType::Short, dm_key, from.clone(), content);
        self.redis.put(&redis_key, &entry)?;
        self.touch_presence(&from, "ONLINE")?;
        self.redis
            .cleanup_oldest_first(&short_key(DM_NAMESPACE, "*"), DM_CAP)?;

        Ok(json!({"message_id": message_id, "redis_key": redis_key}))
    }

    pub(super) fn tool_imc_inbox(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let limit = (args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize).min(50);
        self.touch_presence(&agent, "ONLINE")?;

        let pattern = short_key(
            DM_NAMESPACE,
            &format!("{}:*", escape_glob(&sanitize_agent(&agent))),
        );
        let mut mine: Vec<(String, ShortEntry, Value)> = self
            .scan_pattern_entries(&pattern)?
            .into_iter()
            .filter(|(_, _, parsed)| {
                parsed.get("to").and_then(Value::as_str) == Some(agent.as_str())
            })
            .collect();
        mine.sort_by(|a, b| b.1.created_at.cmp(&a.1.created_at));
        mine.truncate(limit);

        let messages: Vec<Value> = mine
            .iter()
            .map(|(_, entry, parsed)| dm_view(entry, parsed))
            .collect();
        Ok(json!({"agent": agent, "messages": messages, "count": messages.len()}))
    }
}
