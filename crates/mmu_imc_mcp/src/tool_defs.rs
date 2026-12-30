use serde_json::{json, Value};

pub(super) fn tool_defs() -> Vec<Value> {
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
