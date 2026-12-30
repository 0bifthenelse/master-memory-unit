use mmu_core::{short_key, ShortEntry, ShortEntryType};
use serde_json::{json, Value};

use crate::{
    arg_str, dm_view, make_message_id, now_rfc3339, sanitize_agent, validate_agent, validate_text,
    validate_topic, ImcMcpHandler, BOARD_CAP, BOARD_NAMESPACE, DM_CAP, DM_NAMESPACE,
};

impl ImcMcpHandler {
    pub(super) fn scan_board_entries(
        &mut self,
    ) -> Result<Vec<(String, ShortEntry, Value)>, String> {
        let pattern = short_key(BOARD_NAMESPACE, "*");
        let keys = self.redis.scan_keys(&pattern).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = self.redis.get(&key).map_err(|e| e.to_string())? {
                if let Ok(parsed) = serde_json::from_str::<Value>(&entry.content) {
                    out.push((key, entry, parsed));
                }
            }
        }
        Ok(out)
    }

    pub(super) fn scan_dm_entries(&mut self) -> Result<Vec<(String, ShortEntry, Value)>, String> {
        let pattern = short_key(DM_NAMESPACE, "*");
        let keys = self.redis.scan_keys(&pattern).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = self.redis.get(&key).map_err(|e| e.to_string())? {
                if let Ok(parsed) = serde_json::from_str::<Value>(&entry.content) {
                    out.push((key, entry, parsed));
                }
            }
        }
        Ok(out)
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
        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())?;
        self.touch_presence(&agent, "ONLINE")?;
        self.redis
            .cleanup_oldest_first(&short_key(BOARD_NAMESPACE, "*"), BOARD_CAP)
            .map_err(|e| e.to_string())?;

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
        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())?;
        self.touch_presence(&from, "ONLINE")?;
        self.redis
            .cleanup_oldest_first(&short_key(DM_NAMESPACE, "*"), DM_CAP)
            .map_err(|e| e.to_string())?;

        Ok(json!({"message_id": message_id, "redis_key": redis_key}))
    }

    pub(super) fn tool_imc_inbox(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let limit = (args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize).min(50);
        self.touch_presence(&agent, "ONLINE")?;

        let mut mine: Vec<(String, ShortEntry, Value)> = self
            .scan_dm_entries()?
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
