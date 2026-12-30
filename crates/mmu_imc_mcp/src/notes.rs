//! `imc_note`: notes that stay on the dashboard of a room until someone closes them.
use mmu_core::meta_key;
use serde_json::{json, Value};

use crate::dashboard::{optional_text, validate_dashboard_agent};
use crate::rooms::{normalize_room, GENERAL_ROOM};
use crate::{arg_str, now_rfc3339, ImcMcpHandler};

const MAX_NOTE_CHARS: usize = 500;
const MAX_OPEN_NOTES: usize = 50;
const OPEN_TTL_SECONDS: u64 = 1_209_600;
const DONE_TTL_SECONDS: u64 = 86_400;
const SWAP_ATTEMPTS: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Note {
    pub(crate) id: String,
    pub(crate) from: String,
    pub(crate) text: String,
    /// `open`, `doing` or `done`.
    pub(crate) state: String,
    pub(crate) to: Option<String>,
    pub(crate) by: Option<String>,
    created: String,
    pub(crate) updated: String,
}

impl Note {
    fn parse(id: &str, raw: &str) -> Option<Self> {
        let content: Value = serde_json::from_str(raw).ok()?;
        let field = |name: &str| content.get(name).and_then(Value::as_str).map(String::from);
        Some(Note {
            id: id.to_string(),
            from: field("from")?,
            text: field("text")?,
            state: field("state")?,
            to: field("to"),
            by: field("by"),
            created: field("created")?,
            updated: field("updated")?,
        })
    }

    fn serialize(&self, room: &str) -> String {
        json!({
            "v": 1,
            "room": room,
            "from": self.from,
            "text": self.text,
            "state": self.state,
            "to": self.to,
            "by": self.by,
            "created": self.created,
            "updated": self.updated,
        })
        .to_string()
    }

    pub(crate) fn is_done(&self) -> bool {
        self.state == "done"
    }

    fn ttl_seconds(&self) -> u64 {
        if self.is_done() {
            DONE_TTL_SECONDS
        } else {
            OPEN_TTL_SECONDS
        }
    }

    fn answer(&self, room: &str) -> Value {
        let mut answer = json!({"id": self.id, "room": room, "state": self.state});
        if let Some(by) = &self.by {
            answer["by"] = json!(by);
        }
        answer
    }
}

/// What a call asks to change. An empty `to` removes the addressee.
struct NoteChange {
    text: Option<String>,
    to: Option<String>,
    state: Option<String>,
}

impl NoteChange {
    fn read(args: &Value) -> Result<Self, String> {
        let text = optional_text(args, "text")?.map(|text| text.trim().to_string());
        if text.as_deref() == Some("") {
            return Err("EMPTY_TEXT".to_string());
        }
        if text
            .as_ref()
            .is_some_and(|text| text.chars().count() > MAX_NOTE_CHARS)
        {
            return Err("TEXT_TOO_LONG".to_string());
        }
        let to = optional_text(args, "to")?.map(|to| to.trim().to_string());
        if let Some(to) = to.as_deref().filter(|to| !to.is_empty()) {
            validate_dashboard_agent(to)?;
        }
        let state = optional_text(args, "state")?.map(String::from);
        if state
            .as_deref()
            .is_some_and(|state| !matches!(state, "open" | "doing" | "done"))
        {
            return Err("INVALID_STATE: use open, doing or done".to_string());
        }
        Ok(NoteChange { text, to, state })
    }

    fn apply(&self, note: &mut Note, agent: &str) {
        if let Some(text) = &self.text {
            note.text.clone_from(text);
        }
        if let Some(to) = &self.to {
            note.to = Some(to.clone()).filter(|to| !to.is_empty());
        }
        if let Some(state) = &self.state {
            note.state.clone_from(state);
            match state.as_str() {
                "doing" => note.by = Some(agent.to_string()),
                "open" => note.by = None,
                _ => {}
            }
        }
        note.updated = now_rfc3339();
    }

    fn verb(&self) -> &'static str {
        match self.state.as_deref() {
            Some("doing") => "took",
            Some("done") => "closed",
            _ => "changed",
        }
    }
}

fn note_key(room: &str, id: &str) -> String {
    meta_key(&format!("imc_note:{room}:{id}"))
}

impl ImcMcpHandler {
    /// All notes of a room, closed ones included, in no order.
    pub(crate) fn read_notes(&mut self, room: &str) -> Result<Vec<Note>, String> {
        let keys = self.redis.scan_keys(&note_key(room, "*"))?;
        let pairs = self.redis.get_many(&keys)?;
        Ok(pairs
            .iter()
            .filter_map(|(key, raw)| Note::parse(key.rsplit(':').next()?, raw))
            .collect())
    }

    pub(super) fn tool_imc_note(&mut self, args: &Value) -> Result<Value, String> {
        let agent = arg_str(args, "agent")?;
        validate_dashboard_agent(&agent)?;
        let change = NoteChange::read(args)?;
        let own_room = self.read_presence(&agent)?.and_then(|p| p.room);
        let room = match optional_text(args, "room")? {
            Some(raw) => normalize_room(raw)?,
            None => own_room.unwrap_or_else(|| GENERAL_ROOM.to_string()),
        };
        let (note, verb) = match optional_text(args, "id")? {
            Some(id) => (self.change_note(&room, id, &agent, &change)?, change.verb()),
            None => (self.open_note(&room, &agent, &change)?, "opened"),
        };
        let text = format!("{verb} {}", note.id);
        self.post_message(&room, &agent, "NOTE", &text, Some(&note.id))?;
        self.touch_presence(&agent)?;
        Ok(note.answer(&room))
    }

    fn open_note(&mut self, room: &str, agent: &str, change: &NoteChange) -> Result<Note, String> {
        if change.text.is_none() {
            return Err("missing required argument 'text'".to_string());
        }
        let open_count = self
            .read_notes(room)?
            .iter()
            .filter(|note| !note.is_done())
            .count();
        if open_count >= MAX_OPEN_NOTES {
            return Err("ROOM_FULL: close a note first".to_string());
        }
        let number = self
            .redis
            .next_number(&meta_key(&format!("IMC_NOTE:{room}")))?;
        let mut note = Note {
            id: format!("n{number}"),
            from: agent.to_string(),
            state: "open".to_string(),
            created: now_rfc3339(),
            ..Note::default()
        };
        change.apply(&mut note, agent);
        self.save_note(room, "", &note)?
            .then_some(note)
            .ok_or_else(note_busy)
    }

    fn change_note(
        &mut self,
        room: &str,
        id: &str,
        agent: &str,
        change: &NoteChange,
    ) -> Result<Note, String> {
        if change.text.is_none() && change.to.is_none() && change.state.is_none() {
            return Err("INVALID_NOTE: give text, state or to".to_string());
        }
        let not_found = || format!("NOTE_NOT_FOUND: {id} in room {room}");
        // Other characters could name a different key.
        if !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(not_found());
        }
        for _attempt in 0..SWAP_ATTEMPTS {
            let raw = self
                .redis
                .read_text(&note_key(room, id))?
                .ok_or_else(not_found)?;
            let mut note = Note::parse(id, &raw).ok_or_else(not_found)?;
            if change.state.as_deref() == Some("doing") && note.state == "doing" {
                if let Some(by) = note.by.as_deref().filter(|by| *by != agent) {
                    if self.read_presence(by)?.is_some_and(|p| p.is_present()) {
                        return Err(format!("NOTE_TAKEN: {by} works on {id}"));
                    }
                }
            }
            change.apply(&mut note, agent);
            if self.save_note(room, &raw, &note)? {
                return Ok(note);
            }
        }
        Err(note_busy())
    }

    /// False when the stored note is no longer `before`.
    fn save_note(&mut self, room: &str, before: &str, note: &Note) -> Result<bool, String> {
        let key = note_key(room, &note.id);
        self.redis
            .swap_text(&key, before, &note.serialize(room), note.ttl_seconds())
    }
}

fn note_busy() -> String {
    "NOTE_BUSY: send the call again".to_string()
}
