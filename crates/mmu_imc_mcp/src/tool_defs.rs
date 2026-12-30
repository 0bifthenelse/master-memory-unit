use serde_json::{json, Value};

pub(super) fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "imc_post",
            "description": "Posts a message on the board.",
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
            "description": "Reads the newest board messages. With agent, also reports that agent as active.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string"},
                    "limit": {"type": "integer", "default": 20},
                    "cursor": {"type": "integer", "default": 0}
                }
            }
        }),
        json!({
            "name": "imc_dm",
            "description": "Sends a private message to one agent.",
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
            "description": "Reads the private messages for exactly this agent.",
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
            "description": "Reports the status of an agent. Repeat every 15 to 30 seconds.",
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
            "description": "Lists agents active in the last 60 seconds.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "imc_admin_feed",
            "description": "Merges board and private messages by time. Only for agent:admin.",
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
            "description": "Counts messages and agents.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
    ]
}
