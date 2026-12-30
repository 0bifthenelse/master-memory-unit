//! Board messages and private messages: post and read.
use mmu_core::{short_key, ShortEntry, ShortEntryType};
use serde_json::{json, Value};

use crate::rooms::{board_entry_prefix, message_id, normalize_room, room_of_key, GENERAL_ROOM};
use crate::{
    arg_str, dm_view, id_suffix, now_rfc3339, sanitize_agent, validate_agent, validate_text,
    validate_topic, ImcMcpHandler, BOARD_NAMESPACE, DM_NAMESPACE, MESSAGE_TTL_SECONDS,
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

/// Pattern for the private messages of `agent`. Other names can give the same pattern, so check `to`.
pub(crate) fn dm_pattern(agent: &str) -> String {
    let name = format!("{}:*", escape_glob(&sanitize_agent(agent)));
    short_key(DM_NAMESPACE, &name)
}

pub(crate) struct StoredMessage {
    pub(crate) key: String,
    pub(crate) entry: ShortEntry,
    pub(crate) content: Value,
}

impl StoredMessage {
    pub(crate) fn field(&self, name: &str) -> Option<&str> {
        self.content.get(name).and_then(Value::as_str)
    }

    pub(crate) fn sender(&self) -> &str {
        self.field("from").unwrap_or(&self.entry.agent)
    }

    pub(crate) fn board_view(&self) -> Value {
        json!({
            "id": message_id(&self.key),
            "agent": self.sender(),
            "topic": self.field("topic").unwrap_or("GENERAL"),
            "text": self.field("text").unwrap_or(""),
            "created_at": self.entry.created_at,
            "room": room_of_key(&self.key),
        })
    }
}

pub(crate) struct PostedMessage {
    pub(crate) id: String,
    pub(crate) entry_key: String,
    pub(crate) created_at: String,
}

impl ImcMcpHandler {
    /// The messages at `keys`, in the same order. Expired and damaged ones are left out.
    pub(crate) fn load_messages(&mut self, keys: &[String]) -> Result<Vec<StoredMessage>, String> {
        let pairs = self.redis.get_many(keys)?;
        Ok(pairs
            .into_iter()
            .filter_map(|(key, raw)| {
                let entry = ShortEntry::parse(&raw)?;
                let content = serde_json::from_str(&entry.content).ok()?;
                Some(StoredMessage {
                    key,
                    entry,
                    content,
                })
            })
            .collect())
    }

    /// Posts in `room`. `note` is the id of the note that the message is about.
    pub(crate) fn post_message(
        &mut self,
        room: &str,
        agent: &str,
        topic: &str,
        text: &str,
        note: Option<&str>,
    ) -> Result<PostedMessage, String> {
        let mut content = json!({
            "v": 1,
            "chan": "board",
            "from": agent,
            "topic": topic,
            "room": room,
            "ts": now_rfc3339(),
            "text": text,
        });
        if let Some(note) = note {
            content["note"] = json!(note);
        }
        let entry = ShortEntry::new(
            ShortEntryType::Short,
            String::new(),
            agent.to_string(),
            content.to_string(),
        );
        let created_at = entry.created_at.clone();
        let prefix = board_entry_prefix(room);
        let id = self.redis.add_stamped(
            &short_key(BOARD_NAMESPACE, &prefix),
            &prefix,
            &id_suffix(agent),
            entry,
            MESSAGE_TTL_SECONDS,
        )?;
        self.trim_room(room)?;
        Ok(PostedMessage {
            entry_key: format!("{prefix}{id}"),
            id,
            created_at,
        })
    }

    pub(super) fn tool_imc_post(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let text = validate_text(&arg_str(args, "text")?)?;
        let topic = validate_topic(args.get("topic").and_then(Value::as_str));
        let room = match args.get("room").and_then(Value::as_str) {
            Some(raw) => normalize_room(raw)?,
            None => GENERAL_ROOM.to_string(),
        };

        let posted = self.post_message(&room, &agent, &topic, &text, None)?;
        self.touch_presence(&agent)?;
        Ok(json!({
            "message_id": posted.id,
            "redis_key": short_key(BOARD_NAMESPACE, &posted.entry_key),
            "stm_namespace": BOARD_NAMESPACE,
            "stm_key": posted.entry_key,
            "created_at": posted.created_at,
            "room": room,
        }))
    }

    pub(super) fn tool_imc_board(&mut self, args: &Value) -> Result<Value, String> {
        if let Some(agent) = args.get("agent").and_then(Value::as_str) {
            let trimmed = agent.trim();
            if !trimmed.is_empty() {
                self.touch_presence(trimmed)?;
            }
        }
        let limit = (args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize).min(50);
        let cursor = args.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize;
        let room = args
            .get("room")
            .and_then(Value::as_str)
            .map(normalize_room)
            .transpose()?;

        let keys = self.board_keys(room.as_deref())?;
        let page: Vec<String> = keys.into_iter().rev().skip(cursor).take(limit).collect();
        let messages: Vec<Value> = self
            .load_messages(&page)?
            .iter()
            .map(StoredMessage::board_view)
            .collect();
        Ok(json!({"messages": messages, "count": messages.len()}))
    }

    pub(super) fn tool_imc_dm(&mut self, args: &Value) -> Result<Value, String> {
        let from = validate_agent(&arg_str(args, "from")?)?;
        let to = validate_agent(&arg_str(args, "to")?)?;
        let text = validate_text(&arg_str(args, "text")?)?;

        let content = json!({
            "v": 1,
            "chan": "dm",
            "from": from,
            "to": to,
            "ts": now_rfc3339(),
            "text": text,
        })
        .to_string();
        let entry = ShortEntry::new(ShortEntryType::Short, String::new(), from.clone(), content);
        let prefix = format!("{}:", sanitize_agent(&to));
        let key_prefix = short_key(DM_NAMESPACE, &prefix);
        let id = self.redis.add_stamped(
            &key_prefix,
            &prefix,
            &id_suffix(&from),
            entry,
            MESSAGE_TTL_SECONDS,
        )?;
        self.trim_dms()?;
        self.touch_presence(&from)?;
        Ok(json!({"redis_key": format!("{key_prefix}{id}"), "message_id": id}))
    }

    pub(super) fn tool_imc_inbox(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let limit = (args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize).min(50);
        self.touch_presence(&agent)?;

        let mut keys = self.message_keys(&dm_pattern(&agent))?;
        keys.reverse();
        let mut messages: Vec<Value> = Vec::new();
        for page in keys.chunks(limit.max(1)) {
            let stored = self.load_messages(page)?;
            let mine = stored
                .iter()
                .filter(|message| message.field("to") == Some(agent.as_str()))
                .map(|message| dm_view(&message.entry, &message.content));
            messages.extend(mine);
            if messages.len() >= limit {
                break;
            }
        }
        messages.truncate(limit);
        Ok(json!({"agent": agent, "messages": messages, "count": messages.len()}))
    }
}
