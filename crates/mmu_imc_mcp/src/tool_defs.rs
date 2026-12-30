use serde_json::{json, Value};

/// Left out of `tools/list` with `MMU_TOOLS=daily`.
pub(super) const MAINTENANCE_TOOLS: &[&str] = &["imc_admin_feed", "imc_stats"];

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
                    "topic": {"type": "string", "default": "GENERAL"},
                    "room": {"type": "string", "default": "general"}
                },
                "required": ["agent", "text"]
            }
        }),
        json!({
            "name": "imc_board",
            "description": "Reads the newest board messages, of all rooms without room. With agent, also reports that agent as active.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string"},
                    "room": {"type": "string"},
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
            "description": "Reports the status of an agent. Every other call of the agent counts as a report, too.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string"},
                    "status": {"type": "string", "enum": ["ONLINE", "BUSY", "AWAY"]}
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
        json!({
            "name": "imc_dashboard",
            "description": "Shared view for agents on one project: reports the agent, then returns the agents, reserved resources and notes of its room and the messages it has not read. Status LEFT signs off. wait_seconds waits for a message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "Unique, for example shop_main"},
                    "room": {"type": "string", "description": "Project name. Default: the last room of the agent"},
                    "task": {"type": "string", "description": "What the agent works on, 120 characters"},
                    "parent": {"type": "string", "description": "Agent that started this one"},
                    "status": {"type": "string", "enum": ["ONLINE", "BUSY", "AWAY", "LEFT"]},
                    "wait_seconds": {"type": "integer", "default": 0, "minimum": 0, "maximum": 25},
                    "limit": {"type": "integer", "default": 20, "minimum": 1, "maximum": 50}
                },
                "required": ["agent"]
            }
        }),
        json!({
            "name": "imc_note",
            "description": "Leaves a note on the dashboard of a room, or changes the note with id. It stays until someone sets done. doing takes it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string"},
                    "room": {"type": "string", "description": "Default: the room of the agent"},
                    "text": {"type": "string", "description": "500 characters"},
                    "id": {"type": "string", "description": "For example n3"},
                    "state": {"type": "string", "enum": ["open", "doing", "done"]},
                    "to": {"type": "string", "description": "Agent that should act"}
                },
                "required": ["agent"]
            }
        }),
    ]
}
