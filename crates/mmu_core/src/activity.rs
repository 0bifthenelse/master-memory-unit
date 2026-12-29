use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Typed memory activity event corresponding to real MCP access paths.
/// Never emitted for files under /master/memory/unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityEventType {
    Read,
    Write,
    Search,
    Recall,
    CacheHit,
    CacheMiss,
    Update,
    Delete,
}

impl ActivityEventType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActivityEventType::Read => "READ",
            ActivityEventType::Write => "WRITE",
            ActivityEventType::Search => "SEARCH",
            ActivityEventType::Recall => "RECALL",
            ActivityEventType::CacheHit => "CACHE_HIT",
            ActivityEventType::CacheMiss => "CACHE_MISS",
            ActivityEventType::Update => "UPDATE",
            ActivityEventType::Delete => "DELETE",
        }
    }
}

/// A single activity event: a real memory access that occurred at a point
/// in time on a specific path.
#[derive(Debug, Clone)]
pub struct ActivityEvent {
    pub event_type: ActivityEventType,
    pub path: String,
    pub namespace: String,
    pub timestamp: Instant,
}

/// Generates unique, monotonically increasing operation ids. The high 32
/// bits carry the current process id, so ids stay unique across the two
/// separate MCP server processes (`mmu_mcp` and `mmu_short_mcp`) that both
/// publish lifecycle events to the same subscriber.
#[derive(Debug)]
pub struct OpIdGen(AtomicU64);

impl OpIdGen {
    pub fn new() -> Self {
        OpIdGen(AtomicU64::new(0))
    }

    pub fn next(&self) -> u64 {
        ((std::process::id() as u64) << 32) | (self.0.fetch_add(1, Ordering::Relaxed) & 0xFFFF_FFFF)
    }
}

impl Default for OpIdGen {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_id_gen_produces_strictly_increasing_unique_values() {
        let gen = OpIdGen::new();
        let mut previous = None;
        for _ in 0..100 {
            let id = gen.next();
            if let Some(prev) = previous {
                assert!(id > prev, "op ids must be strictly increasing");
            }
            previous = Some(id);
        }
    }
}
