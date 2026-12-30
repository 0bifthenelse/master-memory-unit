//! `master-memory-unit-imc` MCP server: messages, presence, notes and the dashboard for agents.
use mmu_core::{ServerSettings, ShortEntry, ShortMemoryClient};
use serde_json::{json, Value};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

mod admin_feed;
mod dashboard;
mod messages;
mod notes;
mod presence;
mod rooms;
mod text_layouts;
mod tool_defs;
mod waiting;

#[cfg(test)]
mod tests;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "master-memory-unit-imc";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

const BOARD_NAMESPACE: &str = "imc_board";
const DM_NAMESPACE: &str = "imc_dm";
const PRESENCE_NAMESPACE: &str = "imc_presence";
/// Messages in one room.
const BOARD_CAP: usize = 200;
/// Private messages of all agents together.
const DM_CAP: usize = 500;
const ONLINE_WINDOW_SECS: i64 = 60;
const PRESENCE_TTL_SECONDS: u64 = 3600;
/// Lifetime of messages and of read marks: 7 days.
const MESSAGE_TTL_SECONDS: u64 = 604_800;
const ADMIN_ID: &str = "agent:admin";

fn now_rfc3339() -> String {
    mmu_core::record::now_rfc3339()
}

fn parse_rfc3339_epoch_secs(ts: &str) -> Option<i64> {
    OffsetDateTime::parse(ts, &Rfc3339)
        .ok()
        .map(|dt| dt.unix_timestamp())
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

fn rand6hex() -> String {
    let counter = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let pid = std::process::id() as u64;
    let mixed = nanos
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(counter.wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add(pid);
    format!("{:06x}", (mixed ^ (mixed >> 32)) & 0xFFFFFF)
}

fn sanitize_agent(agent: &str) -> String {
    let replaced: String = agent
        .chars()
        .map(|c| {
            if c == ':' || c == '/' || c == ' ' {
                '_'
            } else {
                c
            }
        })
        .collect();
    replaced.chars().take(32).collect()
}

/// What follows the stamp in a message id.
fn id_suffix(agent: &str) -> String {
    format!("-{}-{}", rand6hex(), sanitize_agent(agent))
}

fn validate_agent(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Err("INVALID_AGENT".to_string());
    }
    Ok(trimmed.to_string())
}

fn validate_text(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("EMPTY_TEXT".to_string());
    }
    if trimmed.chars().count() > 2000 {
        return Err("TEXT_TOO_LONG".to_string());
    }
    Ok(trimmed.to_string())
}

fn validate_topic(raw: Option<&str>) -> String {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return "GENERAL".to_string();
    }
    trimmed.chars().take(64).collect()
}

fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| format!("missing required argument '{key}'"))
}

fn dm_message_id(entry: &ShortEntry) -> String {
    entry
        .key
        .rsplit_once(':')
        .map(|(_, id)| id.to_string())
        .unwrap_or_else(|| entry.key.clone())
}

fn dm_view(entry: &ShortEntry, parsed: &Value) -> Value {
    json!({
        "id": dm_message_id(entry),
        "from": parsed.get("from").and_then(Value::as_str).unwrap_or(""),
        "to": parsed.get("to").and_then(Value::as_str).unwrap_or(""),
        "ts": parsed.get("ts").and_then(Value::as_str).unwrap_or(entry.created_at.as_str()),
        "text": parsed.get("text").and_then(Value::as_str).unwrap_or(""),
    })
}

fn dm_summary(entry: &ShortEntry, parsed: &Value, include_text: bool) -> Value {
    let text = parsed.get("text").and_then(Value::as_str).unwrap_or("");
    let preview: String = text.chars().take(120).collect();
    let mut obj = json!({
        "id": dm_message_id(entry),
        "from": parsed.get("from").and_then(Value::as_str).unwrap_or(""),
        "to": parsed.get("to").and_then(Value::as_str).unwrap_or(""),
        "ts": parsed.get("ts").and_then(Value::as_str).unwrap_or(entry.created_at.as_str()),
        "preview": preview,
    });
    if include_text {
        obj["text"] = json!(text);
    }
    obj
}

pub struct ImcMcpHandler {
    redis: ShortMemoryClient,
    addr: String,
    settings: ServerSettings,
    /// False in the main loop: a call that sleeps there would hold up all other agents.
    can_wait: bool,
}

impl ImcMcpHandler {
    pub fn new(addr: &str) -> Result<Self, String> {
        Ok(ImcMcpHandler {
            redis: ShortMemoryClient::new(addr)?,
            addr: addr.to_string(),
            settings: ServerSettings::default(),
            can_wait: false,
        })
    }

    /// A second handler with its own connection, for one call that waits.
    fn to_waiting(&self) -> Result<Self, String> {
        Ok(ImcMcpHandler {
            settings: self.settings,
            can_wait: true,
            ..ImcMcpHandler::new(&self.addr)?
        })
    }

    pub fn handle_request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION}
            })),
            "tools/list" => Ok(self
                .settings
                .list_tools(tool_defs::tool_defs(), tool_defs::MAINTENANCE_TOOLS)),
            "tools/call" => self.handle_tool_call(params),
            _ => Err((-32601, format!("method not found: {method}"))),
        }
    }

    fn handle_tool_call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| (-32602, "missing tool name".to_string()))?;
        let empty = json!({});
        let args = params.get("arguments").unwrap_or(&empty);

        let result = match name {
            "imc_post" => self.tool_imc_post(args),
            "imc_board" => self.tool_imc_board(args),
            "imc_dm" => self.tool_imc_dm(args),
            "imc_inbox" => self.tool_imc_inbox(args),
            "imc_presence" => self.tool_imc_presence(args),
            "imc_online" => self.tool_imc_online(),
            "imc_admin_feed" => self.tool_imc_admin_feed(args),
            "imc_stats" => self.tool_imc_stats(),
            "imc_dashboard" => self.tool_imc_dashboard(args),
            "imc_note" => self.tool_imc_note(args),
            _ => return Err((-32602, format!("unknown tool: {name}"))),
        };

        Ok(self
            .settings
            .answer_tool(text_layouts::LAYOUTS, name, &result))
    }
}

fn main() -> io::Result<()> {
    if mmu_core::rpc::print_version(SERVER_NAME, SERVER_VERSION) {
        return Ok(());
    }
    let addr = mmu_core::redis_addr().map_err(io::Error::other)?;
    let mut handler = ImcMcpHandler::new(&addr).map_err(io::Error::other)?;
    handler.settings = ServerSettings::from_env();
    waiting::serve(handler, io::stdin().lock(), io::stdout())
}
