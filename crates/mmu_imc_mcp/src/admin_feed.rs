//! `imc_admin_feed` and `imc_stats`: the whole traffic, for the admin.
use serde_json::{json, Value};

use crate::messages::StoredMessage;
use crate::{arg_str, dm_summary, now_rfc3339, parse_rfc3339_epoch_secs, ImcMcpHandler, ADMIN_ID};

/// Time in the message, else the time of its entry.
fn message_time(message: &StoredMessage) -> &str {
    message.field("ts").unwrap_or(&message.entry.created_at)
}

fn newest_first(keys: Vec<String>, limit: usize) -> Vec<String> {
    keys.into_iter().rev().take(limit).collect()
}

fn feed_lines(board: &[StoredMessage], dms: &[StoredMessage]) -> Vec<String> {
    let mut events: Vec<(i64, String)> = Vec::with_capacity(board.len() + dms.len());
    for message in board {
        let topic = message.field("topic").unwrap_or("GENERAL");
        let text = message.field("text").unwrap_or("");
        let line = format!("{} [BOARD#{topic}] {text}", message.sender());
        events.push((
            parse_rfc3339_epoch_secs(message_time(message)).unwrap_or(0),
            line,
        ));
    }
    for message in dms {
        let from = message.field("from").unwrap_or("");
        let to = message.field("to").unwrap_or("");
        let text = message.field("text").unwrap_or("");
        let preview: String = text.chars().take(120).collect();
        events.push((
            parse_rfc3339_epoch_secs(message_time(message)).unwrap_or(0),
            format!("{from} -> {to} [DM] {preview}"),
        ));
    }
    events.sort_by_key(|(epoch, _)| *epoch);
    let base = events.first().map_or(0, |(epoch, _)| *epoch);
    events
        .iter()
        .map(|(epoch, line)| format!("T+{}s {line}", (epoch - base).max(0)))
        .collect()
}

impl ImcMcpHandler {
    pub(super) fn tool_imc_admin_feed(&mut self, args: &Value) -> Result<Value, String> {
        let caller = arg_str(args, "caller")?;
        if caller != ADMIN_ID {
            return Err("ADMIN_ONLY".to_string());
        }
        let limit_of = |name: &str| {
            let limit = args.get(name).and_then(Value::as_u64).unwrap_or(20);
            limit.min(50) as usize
        };
        let include_dm_text = args
            .get("include_dm_text")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let (online, _) = self.online_agents()?;
        let board_keys = newest_first(self.board_keys(None)?, limit_of("board_limit"));
        let board = self.load_messages(&board_keys)?;
        let dm_keys = newest_first(self.dm_keys()?, limit_of("dm_limit"));
        let dms = self.load_messages(&dm_keys)?;

        let newest = [board.first(), dms.first()]
            .into_iter()
            .flatten()
            .map(|message| message.entry.created_at.as_str())
            .max()
            .unwrap_or("NONE");
        let summary = format!(
            "ONLINE {} BOARD {} DM {} NEWEST {newest}",
            online.len(),
            board.len(),
            dms.len(),
        );
        Ok(json!({
            "generated_at": now_rfc3339(),
            "online": online,
            "board": board.iter().map(StoredMessage::board_view).collect::<Vec<_>>(),
            "dm_summaries": dms
                .iter()
                .map(|message| dm_summary(&message.entry, &message.content, include_dm_text))
                .collect::<Vec<_>>(),
            "cot_lines": feed_lines(&board, &dms),
            "summary": summary,
        }))
    }

    pub(super) fn tool_imc_stats(&mut self) -> Result<Value, String> {
        let board_keys = self.board_keys(None)?;
        let ends: Vec<String> = board_keys
            .first()
            .into_iter()
            .chain(board_keys.last())
            .cloned()
            .collect();
        let ends = self.load_messages(&ends)?;
        let time_of = |message: Option<&StoredMessage>| {
            message.map_or("NONE".to_string(), |m| message_time(m).to_string())
        };
        let dm_count = self.dm_keys()?.len();
        let (online, presence_count) = self.online_agents()?;
        Ok(json!({
            "board_count": board_keys.len(),
            "dm_count": dm_count,
            "presence_count": presence_count,
            "online_count": online.len(),
            "board_oldest": time_of(ends.first()),
            "board_newest": time_of(ends.last()),
        }))
    }
}
