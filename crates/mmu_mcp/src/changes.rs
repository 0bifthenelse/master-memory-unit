//! `memory_changes`: records written since a date.
use crate::arguments::arg_str;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

/// A date means midnight UTC.
fn parse_since(raw: &str) -> Option<OffsetDateTime> {
    let raw = raw.trim();
    let parsed = if raw.len() == "YYYY-MM-DD".len() {
        OffsetDateTime::parse(&format!("{raw}T00:00:00Z"), &Rfc3339)
    } else {
        OffsetDateTime::parse(raw, &Rfc3339)
    };
    Some(parsed.ok()?.to_offset(UtcOffset::UTC))
}

impl crate::McpHandler {
    pub(crate) fn tool_memory_changes(&mut self, args: &Value) -> Result<Value, String> {
        let since = parse_since(&arg_str(args, "since")?)
            .ok_or("INVALID_SINCE: use YYYY-MM-DD or RFC 3339")?;
        let namespace = args.get("namespace_filter").and_then(Value::as_str);
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(50) as usize;

        let (index, _, _) = self.search.fresh(&self.store, &self.policy)?;
        let mut changes: Vec<_> = index
            .records()
            .filter(|meta| meta.is_below(namespace))
            .filter_map(|meta| {
                let written = OffsetDateTime::parse(&meta.last_write, &Rfc3339).ok()?;
                (written >= since).then_some((written, meta))
            })
            .collect();
        // The records come in path order, and a stable sort keeps it for equal times.
        changes.sort_by_key(|(written, _)| std::cmp::Reverse(*written));

        Ok(json!({
            "since": since.format(&Rfc3339).map_err(|e| e.to_string())?,
            "truncated": changes.len() > max_results,
            "changes": changes.iter().take(max_results).map(|(_, meta)| json!({
                "path": meta.path,
                "revision": meta.revision,
                "last_write": meta.last_write,
                "summary": meta.summary,
                "type": meta.record_type,
            })).collect::<Vec<_>>(),
        }))
    }
}
