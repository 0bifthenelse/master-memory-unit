use mmu_core::short_key;
use serde_json::{json, Value};

use crate::{
    arg_str, dm_summary, now_rfc3339, parse_rfc3339_epoch_secs, ImcMcpHandler, ADMIN_ID,
    DM_NAMESPACE, PRESENCE_NAMESPACE,
};

impl ImcMcpHandler {
    pub(super) fn tool_imc_admin_feed(&mut self, args: &Value) -> Result<Value, String> {
        let caller = arg_str(args, "caller")?;
        if caller != ADMIN_ID {
            return Err("ADMIN_ONLY".to_string());
        }
        let board_limit = (args
            .get("board_limit")
            .and_then(Value::as_u64)
            .unwrap_or(20) as usize)
            .min(50);
        let dm_limit =
            (args.get("dm_limit").and_then(Value::as_u64).unwrap_or(20) as usize).min(50);
        let include_dm_text = args
            .get("include_dm_text")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let online_payload = self.tool_imc_online()?;

        let mut board_sorted = self.scan_board_entries()?;
        board_sorted.sort_by(|a, b| b.1.created_at.cmp(&a.1.created_at));
        board_sorted.truncate(board_limit);

        let board_msgs: Vec<Value> = board_sorted
            .iter()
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

        let mut dm_sorted = self.scan_dm_entries()?;
        dm_sorted.sort_by(|a, b| b.1.created_at.cmp(&a.1.created_at));
        dm_sorted.truncate(dm_limit);

        let dm_summaries: Vec<Value> = dm_sorted
            .iter()
            .map(|(_, entry, parsed)| dm_summary(entry, parsed, include_dm_text))
            .collect();

        struct FeedEvent {
            epoch: i64,
            line: String,
        }
        let mut events: Vec<FeedEvent> = Vec::new();
        for (_, entry, parsed) in &board_sorted {
            let ts = parsed
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or(entry.created_at.as_str());
            let epoch = parse_rfc3339_epoch_secs(ts).unwrap_or(0);
            let from = parsed
                .get("from")
                .and_then(Value::as_str)
                .unwrap_or(entry.agent.as_str());
            let topic = parsed
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("GENERAL");
            let text = parsed.get("text").and_then(Value::as_str).unwrap_or("");
            events.push(FeedEvent {
                epoch,
                line: format!("{from} [BOARD#{topic}] {text}"),
            });
        }
        for (_, entry, parsed) in &dm_sorted {
            let ts = parsed
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or(entry.created_at.as_str());
            let epoch = parse_rfc3339_epoch_secs(ts).unwrap_or(0);
            let from = parsed.get("from").and_then(Value::as_str).unwrap_or("");
            let to = parsed.get("to").and_then(Value::as_str).unwrap_or("");
            let text = parsed.get("text").and_then(Value::as_str).unwrap_or("");
            let preview: String = text.chars().take(120).collect();
            events.push(FeedEvent {
                epoch,
                line: format!("{from} -> {to} [DM] {preview}"),
            });
        }
        events.sort_by_key(|event| event.epoch);
        let base = events.first().map(|e| e.epoch).unwrap_or(0);
        let cot_lines: Vec<String> = events
            .iter()
            .map(|e| format!("T+{}s {}", (e.epoch - base).max(0), e.line))
            .collect();

        let newest_ts = board_sorted
            .first()
            .map(|(_, entry, _)| entry.created_at.clone())
            .into_iter()
            .chain(
                dm_sorted
                    .first()
                    .map(|(_, entry, _)| entry.created_at.clone()),
            )
            .max()
            .unwrap_or_else(|| "NONE".to_string());

        let online_count = online_payload
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let summary = format!(
            "ONLINE {} BOARD {} DM {} NEWEST {}",
            online_count,
            board_msgs.len(),
            dm_summaries.len(),
            newest_ts
        );

        Ok(json!({
            "generated_at": now_rfc3339(),
            "online": online_payload.get("online").cloned().unwrap_or_else(|| json!([])),
            "board": board_msgs,
            "dm_summaries": dm_summaries,
            "cot_lines": cot_lines,
            "summary": summary,
        }))
    }

    pub(super) fn tool_imc_stats(&mut self) -> Result<Value, String> {
        let board_rows = self.scan_board_entries()?;
        let dm_keys = self
            .redis
            .scan_keys(&short_key(DM_NAMESPACE, "*"))
            .map_err(|e| e.to_string())?;
        let presence_keys = self
            .redis
            .scan_keys(&short_key(PRESENCE_NAMESPACE, "*"))
            .map_err(|e| e.to_string())?;
        let online_payload = self.tool_imc_online()?;
        let online_count = online_payload
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(0);

        let mut oldest: Option<String> = None;
        let mut newest: Option<String> = None;
        for (_, entry, parsed) in &board_rows {
            let ts = parsed
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or(entry.created_at.as_str())
                .to_string();
            if oldest.as_ref().map(|o| &ts < o).unwrap_or(true) {
                oldest = Some(ts.clone());
            }
            if newest.as_ref().map(|n| &ts > n).unwrap_or(true) {
                newest = Some(ts);
            }
        }

        Ok(json!({
            "board_count": board_rows.len(),
            "dm_count": dm_keys.len(),
            "presence_count": presence_keys.len(),
            "online_count": online_count,
            "board_oldest": oldest.unwrap_or_else(|| "NONE".to_string()),
            "board_newest": newest.unwrap_or_else(|| "NONE".to_string()),
        }))
    }
}
