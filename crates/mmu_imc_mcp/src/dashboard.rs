//! `imc_dashboard`: reports an agent and returns the shared view of its room: agents, reserved resources,
//! notes and unread messages.
use serde_json::{json, Value};
use std::time::{Duration, Instant};

use crate::messages::{dm_pattern, StoredMessage};
use crate::presence::{validate_status, Presence, PresenceChange};
use crate::rooms::{normalize_room, seen_key, stamp_of, DM_SOURCE, GENERAL_ROOM};
use crate::{arg_str, ImcMcpHandler, MESSAGE_TTL_SECONDS};

const MAX_AGENT_CHARS: usize = 32;
const MAX_TASK_CHARS: usize = 120;
/// Another process that used the name in this time still owns it.
const NAME_WINDOW_SECS: i64 = 600;
const DEFAULT_LIMIT: u64 = 20;
const MAX_LIMIT: u64 = 50;
/// A new agent sees this many older messages of the room.
const FIRST_MESSAGES: usize = 10;
pub(crate) const MAX_WAIT_SECONDS: u64 = 25;
const CLOCK_POLL: Duration = Duration::from_millis(500);

pub(crate) fn validate_dashboard_agent(agent: &str) -> Result<(), String> {
    let is_valid = (1..=MAX_AGENT_CHARS).contains(&agent.len())
        && agent
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if is_valid {
        Ok(())
    } else {
        Err(
            "INVALID_AGENT: use letters, digits, _ and -, 32 at most, for example shop_main"
                .to_string(),
        )
    }
}

pub(crate) fn optional_text<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("argument '{key}' must be a string")),
    }
}

/// A place that messages come from, with its own read mark.
struct Source {
    seen_key: String,
    old_mark: Option<u64>,
    highest_stamp: u64,
}

/// The unread messages at one moment, oldest first, each with the number of its source.
struct Unread {
    clock: u64,
    sources: Vec<Source>,
    messages: Vec<(usize, StoredMessage)>,
}

impl Unread {
    /// How many messages come with this answer. Equal stamps stay together, because the mark is a stamp.
    fn page_len(&self, limit: usize) -> usize {
        let stamp = |at: usize| stamp_of(&self.messages[at].1.key);
        let mut len = limit.min(self.messages.len());
        while len > 0 && len < self.messages.len() && stamp(len) == stamp(len - 1) {
            len += 1;
        }
        len
    }

    /// The new mark of each source after the first `returned` messages. `None` leaves a mark as it is.
    fn new_mark(&self, source: usize, returned: usize) -> Option<u64> {
        let of_source = |(from, _): &&(usize, StoredMessage)| *from == source;
        let (page, rest) = self.messages.split_at(returned);
        if rest.iter().any(|message| of_source(&message)) {
            let last = page.iter().rev().find(of_source);
            return last.map(|(_, message)| stamp_of(&message.key));
        }
        let Source {
            old_mark,
            highest_stamp,
            ..
        } = self.sources[source];
        Some(self.clock.max(highest_stamp).max(old_mark.unwrap_or(0)))
    }
}

impl ImcMcpHandler {
    pub(super) fn tool_imc_dashboard(&mut self, args: &Value) -> Result<Value, String> {
        let agent = arg_str(args, "agent")?;
        validate_dashboard_agent(&agent)?;
        let task = optional_text(args, "task")?.map(str::trim);
        if task.is_some_and(|task| task.chars().count() > MAX_TASK_CHARS) {
            return Err(format!(
                "TASK_TOO_LONG: {MAX_TASK_CHARS} characters at most"
            ));
        }
        let parent = optional_text(args, "parent")?;
        parent.map(validate_dashboard_agent).transpose()?;
        let room = optional_text(args, "room")?
            .map(normalize_room)
            .transpose()?;
        let status = optional_text(args, "status")?;
        self.check_name_is_free(&agent)?;

        if status == Some("LEFT") {
            let old_room = self.read_presence(&agent)?.and_then(|p| p.room);
            self.delete_presence(&agent)?;
            let room = room.or(old_room);
            return Ok(json!({
                "room": room.as_deref().unwrap_or(GENERAL_ROOM),
                "agent": agent,
                "status": "LEFT",
            }));
        }

        let own_room = match room {
            Some(room) => room,
            None => {
                let presence = self.read_presence(&agent)?;
                let room = presence.and_then(|presence| presence.room);
                room.unwrap_or_else(|| GENERAL_ROOM.to_string())
            }
        };
        let change = PresenceChange {
            status: status.map(validate_status).transpose()?,
            room: Some(own_room.clone()),
            task: task.map(String::from),
            parent: parent.map(String::from),
        };
        self.change_presence(&agent, change)?;

        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, MAX_LIMIT) as usize;
        let unread = self.wait_for_unread(&agent, &own_room, wait_time(args))?;
        let returned = unread.page_len(limit);
        for (number, source) in unread.sources.iter().enumerate() {
            if let Some(mark) = unread.new_mark(number, returned) {
                self.redis
                    .raise_number(&source.seen_key, mark, MESSAGE_TTL_SECONDS)?;
            }
        }
        self.dashboard_view(&agent, &own_room, &unread, returned)
    }

    fn check_name_is_free(&mut self, agent: &str) -> Result<(), String> {
        let mut is_taken = |name: &str| -> Result<bool, String> {
            let presence = self.read_presence(name)?;
            Ok(presence.is_some_and(|p| p.is_used_elsewhere(NAME_WINDOW_SECS)))
        };
        if !is_taken(agent)? {
            return Ok(());
        }
        let mut number = 2;
        loop {
            let suffix = format!("_{number}");
            let base = &agent[..agent.len().min(MAX_AGENT_CHARS - suffix.len())];
            let free = format!("{base}{suffix}");
            if !is_taken(&free)? {
                return Err(format!("AGENT_NAME_TAKEN: use {free}"));
            }
            number += 1;
        }
    }

    /// The unread messages at once when there are any, else after `wait`.
    fn wait_for_unread(
        &mut self,
        agent: &str,
        room: &str,
        wait: Duration,
    ) -> Result<Unread, String> {
        let wait = if self.can_wait { wait } else { Duration::ZERO };
        let deadline = Instant::now() + wait;
        loop {
            let unread = self.read_unread(agent, room)?;
            if !unread.messages.is_empty() || Instant::now() >= deadline {
                return Ok(unread);
            }
            // Older servers do not move the clock, so the last look comes at the deadline in any case.
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                std::thread::sleep(left.min(CLOCK_POLL));
                if self.redis.message_clock()? != unread.clock {
                    break;
                }
            }
        }
    }

    fn read_unread(&mut self, agent: &str, room: &str) -> Result<Unread, String> {
        // Before the keys: every message up to this stamp is then in the key lists.
        let clock = self.redis.message_clock()?;
        let mut unread = Unread {
            clock,
            sources: Vec::with_capacity(2),
            messages: Vec::new(),
        };
        for name in [room, DM_SOURCE] {
            let number = unread.sources.len();
            let is_dm = name == DM_SOURCE;
            let seen_key = seen_key(agent, name);
            let old_mark = self.redis.read_number(&seen_key)?;
            let mut keys = if is_dm {
                self.message_keys(&dm_pattern(agent))?
            } else {
                self.board_keys(Some(room))?
            };
            let highest_stamp = keys.last().map_or(0, |key| stamp_of(key));
            keys.retain(|key| old_mark.is_none_or(|mark| stamp_of(key) > mark));
            let mut messages = self.load_messages(&keys)?;
            messages.retain(|message| {
                message.sender() != agent && (!is_dm || message.field("to") == Some(agent))
            });
            if old_mark.is_none() && !is_dm {
                messages.drain(..messages.len().saturating_sub(FIRST_MESSAGES));
            }
            unread
                .messages
                .extend(messages.into_iter().map(|message| (number, message)));
            unread.sources.push(Source {
                seen_key,
                old_mark,
                highest_stamp,
            });
        }
        unread
            .messages
            .sort_by_key(|(_, message)| stamp_of(&message.key));
        Ok(unread)
    }

    fn dashboard_view(
        &mut self,
        agent: &str,
        room: &str,
        unread: &Unread,
        returned: usize,
    ) -> Result<Value, String> {
        let mut present: Vec<Presence> = self.read_presences()?;
        present.retain(|p| p.room.as_deref() == Some(room) && p.is_present());
        present.sort_by(|a, b| {
            (b.agent == agent)
                .cmp(&(a.agent == agent))
                .then_with(|| b.ts.cmp(&a.ts))
        });
        let mut locks = self.redis.held_locks()?;
        locks.retain(|lock| present.iter().any(|p| p.agent == lock.holder));
        let mut notes = self.read_notes(room)?;
        let note_count = notes.len();
        notes.retain(|note| !note.is_done());
        let done_count = note_count - notes.len();
        notes.sort_by(|a, b| {
            (a.state != "doing")
                .cmp(&(b.state != "doing"))
                .then_with(|| b.updated.cmp(&a.updated))
        });

        let mut answer = json!({
            "room": room,
            "agent": agent,
            "unread": unread.messages.len(),
            "agents": present.iter().map(|p| with_present(
                json!({"agent": p.agent, "status": p.status, "idle_seconds": p.idle_seconds()}),
                &[("task", p.task.as_deref()), ("parent", p.parent.as_deref())],
            )).collect::<Vec<_>>(),
            "locks": locks.iter().map(|lock| json!({
                "resource": lock.resource,
                "holder": lock.holder,
                "note": lock.note,
                "expires_in_seconds": lock.expires_in_seconds,
            })).collect::<Vec<_>>(),
            "notes": notes.iter().map(|note| with_present(
                json!({"id": note.id, "state": note.state, "from": note.from, "text": note.text}),
                &[("by", note.by.as_deref()), ("to", note.to.as_deref())],
            )).collect::<Vec<_>>(),
            "done_notes": done_count,
            "messages": unread.messages[..returned].iter().map(|(_, message)| with_present(
                json!({
                    "from": message.sender(),
                    "created_at": message.entry.created_at,
                    "text": message.field("text").unwrap_or(""),
                }),
                &[("to", message.field("to"))],
            )).collect::<Vec<_>>(),
        });
        let left = unread.messages.len() - returned;
        if left > 0 {
            answer["more"] = json!(left);
        }
        Ok(answer)
    }
}

/// `row` with the optional fields that have a value.
fn with_present(mut row: Value, fields: &[(&str, Option<&str>)]) -> Value {
    for (name, value) in fields {
        if let Some(value) = value {
            row[*name] = json!(value);
        }
    }
    row
}

/// `wait_seconds` of a call, 25 seconds at most.
pub(crate) fn wait_time(args: &Value) -> Duration {
    let seconds = args.get("wait_seconds").and_then(Value::as_u64);
    Duration::from_secs(seconds.unwrap_or(0).min(MAX_WAIT_SECONDS))
}
