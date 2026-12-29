use mmu_core::{short_key, ShortEntry, ShortEntryType, ShortMemoryClient};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "master-memory-unit-imc";
const SERVER_VERSION: &str = "0.1.0";
const DEFAULT_REDIS_ADDR: &str = "redis+unix:///run/mmu-stm/REDIS.SOCK";

const BOARD_NAMESPACE: &str = "imc_board";
const DM_NAMESPACE: &str = "imc_dm";
const PRESENCE_NAMESPACE: &str = "imc_presence";
const BOARD_CAP: usize = 200;
const DM_CAP: usize = 500;
const ONLINE_WINDOW_SECS: i64 = 60;
const PRESENCE_STALE_SECS: i64 = 300;
const ADMIN_ID: &str = "agent:admin";

fn now_rfc3339() -> String {
    mmu_core::record::now_rfc3339()
}

fn parse_rfc3339_epoch_secs(ts: &str) -> Option<i64> {
    OffsetDateTime::parse(ts, &Rfc3339)
        .ok()
        .map(|dt| dt.unix_timestamp())
}

fn resolve_dedicated_redis_addr_value(addr: &str) -> Result<String, String> {
    if addr != DEFAULT_REDIS_ADDR {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: expected {DEFAULT_REDIS_ADDR}"
        ));
    }
    Ok(addr.to_string())
}

pub fn resolve_dedicated_redis_addr() -> Result<String, String> {
    let addr = env::var("MMU_SHORT_REDIS_ADDR").unwrap_or_else(|_| DEFAULT_REDIS_ADDR.to_string());
    resolve_dedicated_redis_addr_value(&addr)
}

fn verify_dedicated_redis(client: &mut ShortMemoryClient, socket: &str) -> Result<(), String> {
    let pong = client.ping().map_err(|error| error.to_string())?;
    if pong != "PONG" {
        return Err(format!("DEDICATED_REDIS_REQUIRED: PING returned {pong}"));
    }
    let port = client
        .config_get("port")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "DEDICATED_REDIS_REQUIRED: CONFIG GET port returned no value".to_string())?;
    if port != "0" {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: CONFIG GET port returned {port}, expected 0"
        ));
    }
    let databases = client
        .config_get("databases")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            "DEDICATED_REDIS_REQUIRED: CONFIG GET databases returned no value".to_string()
        })?;
    if databases != "1" {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: CONFIG GET databases returned {databases}, expected 1"
        ));
    }
    let configured_socket = client
        .config_get("unixsocket")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            "DEDICATED_REDIS_REQUIRED: CONFIG GET unixsocket returned no value".to_string()
        })?;
    if configured_socket != socket {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: expected unix socket {socket}, found {configured_socket}"
        ));
    }
    Ok(())
}

fn ensure_dedicated_redis_at(
    addr: &str,
    socket: &str,
    redis_dir: &Path,
    config_path: &Path,
    redis_binary: &str,
) -> Result<(), String> {
    if let Ok(mut client) = ShortMemoryClient::open(addr) {
        return verify_dedicated_redis(&mut client, socket);
    }

    fs::create_dir_all(redis_dir).map_err(|error| error.to_string())?;
    fs::set_permissions(redis_dir, fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    Command::new(redis_binary)
        .arg(config_path)
        .arg("--daemonize")
        .arg("yes")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("DEDICATED_REDIS_REQUIRED: cannot spawn redis-server: {error}"))?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last_error = "socket did not become ready".to_string();
    while Instant::now() < deadline {
        match ShortMemoryClient::open(addr) {
            Ok(mut client) => match verify_dedicated_redis(&mut client, socket) {
                Ok(()) => return Ok(()),
                Err(error) => return Err(error),
            },
            Err(error) => last_error = error.to_string(),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "DEDICATED_REDIS_REQUIRED: {last_error}; socket {socket} was not ready within 5 seconds"
    ))
}

pub fn ensure_dedicated_redis() -> Result<(), String> {
    let addr = resolve_dedicated_redis_addr()?;
    ensure_dedicated_redis_at(
        &addr,
        "/run/mmu-stm/REDIS.SOCK",
        Path::new("/run/mmu-stm"),
        Path::new("/master/storage/alpha/repository/master/memory/config/REDIS_CONF"),
        "/usr/bin/redis-server",
    )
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

fn make_message_id(agent: &str) -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("{millis}-{}-{}", rand6hex(), sanitize_agent(agent))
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
}

impl ImcMcpHandler {
    pub fn new(addr: &str) -> Result<Self, String> {
        let redis = ShortMemoryClient::open(addr).map_err(|e| e.to_string())?;
        Ok(ImcMcpHandler { redis })
    }

    fn touch_presence(&mut self, agent: &str, status: &str) -> Result<(), String> {
        let sanitized = sanitize_agent(agent);
        let redis_key = short_key(PRESENCE_NAMESPACE, &sanitized);
        let content = json!({
            "v": 1,
            "agent": agent,
            "status": status,
            "ts": now_rfc3339(),
        })
        .to_string();
        let entry = ShortEntry::new(ShortEntryType::Short, sanitized, agent.to_string(), content);
        self.redis
            .put(&redis_key, &entry)
            .map_err(|e| e.to_string())
    }

    fn scan_board_entries(&mut self) -> Result<Vec<(String, ShortEntry, Value)>, String> {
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

    fn scan_dm_entries(&mut self) -> Result<Vec<(String, ShortEntry, Value)>, String> {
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

    fn tool_defs(&self) -> Vec<Value> {
        vec![
            json!({
                "name": "imc_post",
                "description": "Posts a message to the public IMC board, synced into STM namespace imc_board.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "agent": {"type": "string"},
                        "text": {"type": "string"},
                        "topic": {"type": "string", "default": "GENERAL"}
                    },
                    "required": ["agent", "text"]
                }
            }),
            json!({
                "name": "imc_board",
                "description": "Reads the newest IMC board messages, optionally touching the caller's presence.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "agent": {"type": "string"},
                        "limit": {"type": "integer", "default": 20},
                        "cursor": {"type": "integer", "default": 0}
                    },
                    "required": []
                }
            }),
            json!({
                "name": "imc_dm",
                "description": "Sends a private direct message from one agent to another over IMC.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "from": {"type": "string"},
                        "to": {"type": "string"},
                        "text": {"type": "string"}
                    },
                    "required": ["from", "to", "text"]
                }
            }),
            json!({
                "name": "imc_inbox",
                "description": "Reads private direct messages addressed to exactly this agent.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "agent": {"type": "string"},
                        "limit": {"type": "integer", "default": 20}
                    },
                    "required": ["agent"]
                }
            }),
            json!({
                "name": "imc_presence",
                "description": "Heartbeats an agent's live presence status.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "agent": {"type": "string"},
                        "status": {"type": "string", "enum": ["ONLINE", "BUSY", "AWAY"], "default": "ONLINE"}
                    },
                    "required": ["agent"]
                }
            }),
            json!({
                "name": "imc_online",
                "description": "Lists agents active within the last 60 seconds.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            }),
            json!({
                "name": "imc_admin_feed",
                "description": "Admin-only chain-of-thought style live feed merging board and DM summaries.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "caller": {"type": "string"},
                        "board_limit": {"type": "integer", "default": 20},
                        "dm_limit": {"type": "integer", "default": 20},
                        "include_dm_text": {"type": "boolean", "default": true}
                    },
                    "required": ["caller"]
                }
            }),
            json!({
                "name": "imc_stats",
                "description": "Reports IMC board, DM, presence, and online counts.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            }),
        ]
    }

    pub fn handle_request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION}
            })),
            "tools/list" => Ok(json!({"tools": self.tool_defs()})),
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
            _ => return Err((-32602, format!("unknown tool: {name}"))),
        };

        match result {
            Ok(payload) => Ok(json!({
                "content": [{"type": "text", "text": payload.to_string()}],
                "isError": false
            })),
            Err(message) => Ok(json!({
                "content": [{"type": "text", "text": message}],
                "isError": true
            })),
        }
    }

    fn tool_imc_post(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_imc_board(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_imc_dm(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_imc_inbox(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_imc_presence(&mut self, args: &Value) -> Result<Value, String> {
        let agent = validate_agent(&arg_str(args, "agent")?)?;
        let status_raw = args
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("ONLINE");
        let status = match status_raw {
            "ONLINE" | "BUSY" | "AWAY" => status_raw.to_string(),
            _ => return Err("INVALID_STATUS".to_string()),
        };
        self.touch_presence(&agent, &status)?;
        Ok(json!({"agent": agent, "status": status, "last_seen": now_rfc3339()}))
    }

    fn tool_imc_online(&mut self) -> Result<Value, String> {
        let pattern = short_key(PRESENCE_NAMESPACE, "*");
        let keys = self.redis.scan_keys(&pattern).map_err(|e| e.to_string())?;
        let now = OffsetDateTime::now_utc().unix_timestamp();

        let mut online: Vec<(String, Value)> = Vec::new();
        let mut stale_keys: Vec<String> = Vec::new();
        for key in keys {
            let Some(entry) = self.redis.get(&key).map_err(|e| e.to_string())? else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<Value>(&entry.content) else {
                continue;
            };
            let ts = parsed
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or(entry.created_at.as_str());
            let Some(epoch) = parse_rfc3339_epoch_secs(ts) else {
                continue;
            };
            let idle = (now - epoch).max(0);
            if idle > PRESENCE_STALE_SECS {
                stale_keys.push(key);
                continue;
            }
            if idle <= ONLINE_WINDOW_SECS {
                online.push((
                    ts.to_string(),
                    json!({
                        "agent": parsed.get("agent").and_then(Value::as_str).unwrap_or(entry.agent.as_str()),
                        "status": parsed.get("status").and_then(Value::as_str).unwrap_or("ONLINE"),
                        "last_seen": ts,
                        "idle_seconds": idle,
                    }),
                ));
            }
        }
        for key in stale_keys {
            let _ = self.redis.delete(&key);
        }
        online.sort_by(|a, b| b.0.cmp(&a.0));
        let entries: Vec<Value> = online.into_iter().map(|(_, v)| v).collect();
        Ok(json!({"online": entries, "count": entries.len()}))
    }

    fn tool_imc_admin_feed(&mut self, args: &Value) -> Result<Value, String> {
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

    fn tool_imc_stats(&mut self) -> Result<Value, String> {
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

pub fn handle_line(handler: &mut ImcMcpHandler, line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let request: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => {
            return Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})
                    .to_string(),
            )
        }
    };

    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let empty_params = json!({});
    let params = request.get("params").unwrap_or(&empty_params);

    if id.is_none() {
        let _ = handler.handle_request(method, params);
        return None;
    }

    let response = match handler.handle_request(method, params) {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    };
    Some(response.to_string())
}

pub fn run_stdio_loop<R: BufRead, W: Write>(
    handler: &mut ImcMcpHandler,
    mut input: R,
    mut output: W,
) -> io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes_read = input.read_line(&mut line)?;
        if bytes_read == 0 {
            break;
        }
        if let Some(response) = handle_line(handler, &line) {
            output.write_all(response.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn run_main_with_io<R: BufRead, W: Write, F>(
    input: R,
    output: W,
    addr: &str,
    ensure: F,
) -> io::Result<()>
where
    F: FnOnce() -> Result<(), String>,
{
    resolve_dedicated_redis_addr_value(addr).map_err(io::Error::other)?;
    ensure().map_err(io::Error::other)?;
    let mut handler = ImcMcpHandler::new(addr).map_err(io::Error::other)?;
    run_stdio_loop(&mut handler, input, output)
}

fn main() -> io::Result<()> {
    let addr = resolve_dedicated_redis_addr().map_err(io::Error::other)?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_main_with_io(stdin.lock(), stdout.lock(), &addr, ensure_dedicated_redis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::process::Child;

    struct TestRedis {
        child: Child,
        dir: std::path::PathBuf,
        pub addr: String,
    }

    impl TestRedis {
        fn start() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mmu_imc_mcp_test_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let socket_path = dir.join("REDIS.SOCK");
            let config_path = dir.join("redis.conf");
            {
                let mut file = std::fs::File::create(&config_path).unwrap();
                writeln!(
                    file,
                    "port 0\nunixsocket {}\ndir {}\nmaxmemory 8gb\nmaxmemory-policy allkeys-lru\nappendonly no\nsave \"\"\nprotected-mode no\ndaemonize no\n",
                    socket_path.display(),
                    dir.display()
                )
                .unwrap();
            }

            let child = Command::new("redis-server")
                .arg(&config_path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("redis-server must be installed to run imc_mcp live tests");

            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if UnixStream::connect(&socket_path).is_ok() {
                    break;
                }
                if Instant::now() > deadline {
                    panic!(
                        "redis-server did not become ready on socket {}",
                        socket_path.display()
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }

            TestRedis {
                child,
                dir,
                addr: format!("redis+unix://{}", socket_path.display()),
            }
        }
    }

    impl Drop for TestRedis {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn temp_handler() -> (ImcMcpHandler, TestRedis) {
        let server = TestRedis::start();
        let handler = ImcMcpHandler::new(&server.addr).unwrap();
        (handler, server)
    }

    fn call(handler: &mut ImcMcpHandler, name: &str, args: Value) -> Value {
        let request = json!({"name": name, "arguments": args});
        let result = handler.handle_request("tools/call", &request).unwrap();
        let text = result["content"][0]["text"].as_str().unwrap().to_string();
        if result["isError"] == true {
            panic!("tool {name} failed: {text}");
        }
        serde_json::from_str(&text).unwrap()
    }

    fn call_err(handler: &mut ImcMcpHandler, name: &str, args: Value) -> String {
        let request = json!({"name": name, "arguments": args});
        let result = handler.handle_request("tools/call", &request).unwrap();
        assert_eq!(result["isError"], true);
        result["content"][0]["text"].as_str().unwrap().to_string()
    }

    #[test]
    fn tools_list_includes_exactly_the_eight_imc_names() {
        let (mut handler, _server) = temp_handler();
        let result = handler.handle_request("tools/list", &json!({})).unwrap();
        let names: Vec<String> = result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for expected in [
            "imc_post",
            "imc_board",
            "imc_dm",
            "imc_inbox",
            "imc_presence",
            "imc_online",
            "imc_admin_feed",
            "imc_stats",
        ] {
            assert!(
                names.contains(&expected.to_string()),
                "missing tool {expected}"
            );
        }
        assert_eq!(names.len(), 8);
    }

    #[test]
    fn board_post_then_board_read_contains_it() {
        let (mut handler, _server) = temp_handler();
        let post = call(
            &mut handler,
            "imc_post",
            json!({"agent": "agent:test", "text": "hello board", "topic": "T1"}),
        );
        let message_id = post["message_id"].as_str().unwrap();

        let board = call(&mut handler, "imc_board", json!({"limit": 5}));
        let ids: Vec<&str> = board["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&message_id));
    }

    #[test]
    fn dm_send_then_recipient_inbox_contains_it_and_third_party_is_empty() {
        let (mut handler, _server) = temp_handler();
        call(
            &mut handler,
            "imc_dm",
            json!({"from": "agent:alice", "to": "agent:bob", "text": "hi bob"}),
        );

        let bob_inbox = call(&mut handler, "imc_inbox", json!({"agent": "agent:bob"}));
        assert_eq!(bob_inbox["count"], 1);
        assert_eq!(bob_inbox["messages"][0]["text"], "hi bob");

        let eve_inbox = call(&mut handler, "imc_inbox", json!({"agent": "agent:eve"}));
        assert_eq!(eve_inbox["count"], 0);
    }

    #[test]
    fn stm_visibility_scan_finds_posted_board_key() {
        let (mut handler, server) = temp_handler();
        let post = call(
            &mut handler,
            "imc_post",
            json!({"agent": "agent:test", "text": "visible via stm"}),
        );
        let message_id = post["message_id"].as_str().unwrap().to_string();
        let expected_key = short_key(BOARD_NAMESPACE, &message_id);

        let mut redis = ShortMemoryClient::open(&server.addr).unwrap();
        let entry = redis.get(&expected_key).unwrap();
        assert!(
            entry.is_some(),
            "expected {expected_key} to be a plain STM entry"
        );
    }

    #[test]
    fn empty_text_rejected() {
        let (mut handler, _server) = temp_handler();
        let error = call_err(
            &mut handler,
            "imc_post",
            json!({"agent": "agent:test", "text": "   "}),
        );
        assert_eq!(error, "EMPTY_TEXT");
    }

    #[test]
    fn overlong_text_rejected() {
        let (mut handler, _server) = temp_handler();
        let long_text = "x".repeat(2001);
        let error = call_err(
            &mut handler,
            "imc_post",
            json!({"agent": "agent:test", "text": long_text}),
        );
        assert_eq!(error, "TEXT_TOO_LONG");
    }

    #[test]
    fn presence_then_online_contains_agent_and_excludes_stale() {
        let (mut handler, _server) = temp_handler();
        call(
            &mut handler,
            "imc_presence",
            json!({"agent": "agent:fresh", "status": "ONLINE"}),
        );

        let stale_content = json!({
            "v": 1, "agent": "agent:stale", "status": "ONLINE",
            "ts": "2000-01-01T00:00:00Z",
        })
        .to_string();
        let stale_entry = ShortEntry::new(
            ShortEntryType::Short,
            "agent_stale".to_string(),
            "agent:stale".to_string(),
            stale_content,
        );
        handler
            .redis
            .put(&short_key(PRESENCE_NAMESPACE, "agent_stale"), &stale_entry)
            .unwrap();

        let online = call(&mut handler, "imc_online", json!({}));
        let agents: Vec<&str> = online["online"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["agent"].as_str().unwrap())
            .collect();
        assert!(agents.contains(&"agent:fresh"));
        assert!(!agents.contains(&"agent:stale"));
    }

    #[test]
    fn non_admin_feed_rejected_admin_feed_contains_board_text() {
        let (mut handler, _server) = temp_handler();
        call(
            &mut handler,
            "imc_post",
            json!({"agent": "agent:test", "text": "ADMIN_FEED_MARKER_XYZ"}),
        );

        let error = call_err(
            &mut handler,
            "imc_admin_feed",
            json!({"caller": "agent:test"}),
        );
        assert_eq!(error, "ADMIN_ONLY");

        let feed = call(
            &mut handler,
            "imc_admin_feed",
            json!({"caller": "agent:admin"}),
        );
        let lines: Vec<&str> = feed["cot_lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap())
            .collect();
        assert!(lines.iter().any(|l| l.contains("ADMIN_FEED_MARKER_XYZ")));
    }

    #[test]
    fn board_read_with_agent_touches_presence_so_online_sees_reader() {
        let (mut handler, _server) = temp_handler();
        call(
            &mut handler,
            "imc_board",
            json!({"agent": "agent:reader", "limit": 1}),
        );

        let online = call(&mut handler, "imc_online", json!({}));
        let agents: Vec<&str> = online["online"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["agent"].as_str().unwrap())
            .collect();
        assert!(agents.contains(&"agent:reader"));
    }
}
