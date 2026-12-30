//! Most recent successful read reported by `memory_initialize`.
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
struct LastRead {
    path: String,
    timestamp: String,
    request_sequence: u64,
    source: String,
}

#[derive(Default)]
pub(crate) struct LastReadTracker {
    next_request_sequence: u64,
    latest: Option<LastRead>,
}

impl LastReadTracker {
    pub(crate) fn begin_request(&mut self) -> u64 {
        self.next_request_sequence = self.next_request_sequence.saturating_add(1);
        self.next_request_sequence
    }

    /// The number that `begin_request` gave to the call in progress.
    pub(crate) fn current_request(&self) -> u64 {
        self.next_request_sequence
    }

    pub(crate) fn complete(&mut self, request_sequence: u64, path: &str, timestamp: &str) {
        if self
            .latest
            .as_ref()
            .is_some_and(|latest| latest.request_sequence >= request_sequence)
        {
            return;
        }
        self.latest = Some(LastRead {
            path: path.to_string(),
            timestamp: timestamp.to_string(),
            request_sequence,
            source: "agent:mcp".to_string(),
        });
    }

    pub(crate) fn as_json(&self) -> Value {
        match &self.latest {
            Some(latest) => json!({
                "path": latest.path,
                "timestamp": latest.timestamp,
                "request_sequence": latest.request_sequence,
                "source": latest.source,
            }),
            None => Value::Null,
        }
    }
}
