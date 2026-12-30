use serde_json::{json, Value};

use crate::{arg_str, ShortMcpHandler};

const DEFAULT_TTL_SECONDS: u64 = 900;
const MAX_TTL_SECONDS: u64 = 3600;

fn invalid_ttl() -> String {
    "INVALID_LOCK: ttl_seconds must be from 1 to 3600".to_string()
}

impl ShortMcpHandler {
    pub(super) fn tool_short_lock(&mut self, args: &Value) -> Result<Value, String> {
        let resource = arg_str(args, "resource")?;
        let agent = arg_str(args, "agent")?;
        let note = args.get("note").and_then(Value::as_str).unwrap_or("");
        let ttl_seconds = match args.get("ttl_seconds") {
            None | Some(Value::Null) => DEFAULT_TTL_SECONDS,
            Some(value) => value.as_u64().ok_or_else(invalid_ttl)?,
        };
        if !(1..=MAX_TTL_SECONDS).contains(&ttl_seconds) {
            return Err(invalid_ttl());
        }

        let state = self.redis.lock(&resource, &agent, note, ttl_seconds)?;
        Ok(json!({
            "acquired": state.acquired,
            "holder": state.holder,
            "note": state.note,
            "expires_in_seconds": state.expires_in_seconds,
        }))
    }

    pub(super) fn tool_short_unlock(&mut self, args: &Value) -> Result<Value, String> {
        let resource = arg_str(args, "resource")?;
        let agent = arg_str(args, "agent")?;
        let released = self.redis.unlock(&resource, &agent)?;
        Ok(json!({"released": released}))
    }
}
