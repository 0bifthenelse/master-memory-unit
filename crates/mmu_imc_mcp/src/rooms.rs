//! Rooms: one part of the board for each project. Finds message keys and sorts them by id.
use mmu_core::{meta_key, short_key};

use crate::{ImcMcpHandler, BOARD_CAP, BOARD_NAMESPACE, DM_CAP, DM_NAMESPACE};

pub(crate) const GENERAL_ROOM: &str = "general";
/// Stands for the private messages where a room is expected.
pub(crate) const DM_SOURCE: &str = "dm";
const INVALID_ROOM: &str = "INVALID_ROOM: use the project name, for example shop";

/// `project/My-Shop` and `my_shop` are the same room. `dm` names the private messages in read marks.
pub(crate) fn normalize_room(raw: &str) -> Result<String, String> {
    let room = raw.trim().to_ascii_lowercase().replace('-', "_");
    let room = room.strip_prefix("project/").unwrap_or(&room);
    let is_valid = (1..=40).contains(&room.len())
        && room != DM_SOURCE
        && room
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if is_valid {
        Ok(room.to_string())
    } else {
        Err(INVALID_ROOM.to_string())
    }
}

/// Start of an entry name on the board. The general room has no room part, as before rooms existed.
pub(crate) fn board_entry_prefix(room: &str) -> String {
    if room == GENERAL_ROOM {
        String::new()
    } else {
        format!("{room}:")
    }
}

/// The room of a board key.
pub(crate) fn room_of_key(key: &str) -> &str {
    let name = key
        .strip_prefix(&short_key(BOARD_NAMESPACE, ""))
        .unwrap_or(key);
    name.rsplit_once(':').map_or(GENERAL_ROOM, |(room, _)| room)
}

pub(crate) fn message_id(key: &str) -> &str {
    key.rsplit(':').next().unwrap_or(key)
}

/// Milliseconds at the start of the message id.
pub(crate) fn stamp_of(key: &str) -> u64 {
    let id = message_id(key);
    let digits = id.split('-').next().unwrap_or(id);
    digits.parse().unwrap_or(0)
}

/// Key of the newest message that `agent` has read in `source`: a room, or `dm`.
pub(crate) fn seen_key(agent: &str, source: &str) -> String {
    meta_key(&format!("imc_seen:{agent}:{source}"))
}

fn sort_by_id(keys: &mut [String]) {
    keys.sort_by(|a, b| (stamp_of(a), message_id(a)).cmp(&(stamp_of(b), message_id(b))));
}

impl ImcMcpHandler {
    /// Message keys for `pattern`, oldest first.
    pub(crate) fn message_keys(&mut self, pattern: &str) -> Result<Vec<String>, String> {
        let mut keys = self.redis.list_keys(pattern)?;
        sort_by_id(&mut keys);
        Ok(keys)
    }

    /// Board keys of one room, or of all rooms, oldest first.
    pub(crate) fn board_keys(&mut self, room: Option<&str>) -> Result<Vec<String>, String> {
        let name = format!("{}*", room.map(board_entry_prefix).unwrap_or_default());
        let mut keys = self.message_keys(&short_key(BOARD_NAMESPACE, &name))?;
        if let Some(room) = room {
            keys.retain(|key| room_of_key(key) == room);
        }
        Ok(keys)
    }

    pub(crate) fn dm_keys(&mut self) -> Result<Vec<String>, String> {
        self.message_keys(&short_key(DM_NAMESPACE, "*"))
    }

    pub(crate) fn trim_room(&mut self, room: &str) -> Result<(), String> {
        let keys = self.board_keys(Some(room))?;
        self.delete_oldest(&keys, BOARD_CAP)
    }

    pub(crate) fn trim_dms(&mut self) -> Result<(), String> {
        let keys = self.dm_keys()?;
        self.delete_oldest(&keys, DM_CAP)
    }

    fn delete_oldest(&mut self, keys: &[String], keep_count: usize) -> Result<(), String> {
        let excess = keys.len().saturating_sub(keep_count);
        self.redis.delete_many(&keys[..excess])
    }
}
