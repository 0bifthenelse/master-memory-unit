use mmu_core::{ActivityEvent, ActivityEventType};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// Current display state of a recently-accessed memory node.
#[derive(Debug, Clone)]
pub struct ActivityState {
    pub event_type: ActivityEventType,
    pub last_access: Instant,
    pub last_read: Option<Instant>,
}

impl ActivityState {
    fn new(event_type: ActivityEventType, last_access: Instant) -> Self {
        ActivityState {
            event_type,
            last_access,
            last_read: (event_type == ActivityEventType::Read).then_some(last_access),
        }
    }
}

/// Blink phase for rendering orange dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlinkPhase {
    /// Dot is fully visible (bright orange)
    Visible,
    /// Dot is dimmed or hidden during blink cycle
    Hidden,
}

/// Describes how a node should be rendered based on recent activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityIndicator {
    /// No recent activity
    None,
    /// Strong activity - bright blinking orange dot
    Strong(BlinkPhase),
    /// Dim/fading activity - dimmed orange, not blinking
    Dim,
    /// Aggregated activity from children (parent node) - dimmer orange
    Aggregated(BlinkPhase),
}

/// Configuration for recent-activity tracking and blink animation.
#[derive(Debug, Clone, Copy)]
pub struct ActivityConfig {
    /// Blink interval in milliseconds (default: 550)
    pub blink_interval_ms: u64,
    /// Duration of strong (bright) state in seconds (default: 5)
    pub strong_window_secs: u64,
    /// Duration of dim/fading state in seconds (default: 15)
    pub dim_window_secs: u64,
}

impl Default for ActivityConfig {
    fn default() -> Self {
        ActivityConfig {
            blink_interval_ms: 550,
            strong_window_secs: 5,
            dim_window_secs: 15,
        }
    }
}

// ── Deployment Animator ────────────────────────────────────────────────────

/// Distinguishes MCP-originated activity from filesystem watcher events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivitySource {
    Mcp,
    Filesystem,
}

/// A normalized relative path with pre-computed slash-boundary prefix offsets.
/// Depth zero denotes the memory root.
#[derive(Debug, Clone)]
pub struct ActivityPath {
    pub relative: Box<str>,
    /// Byte offsets of each `/` separator (including the trailing end of
    /// each component).  `prefix_ends[0]` is the first component's end
    /// byte index, so `&relative[..prefix_ends[d-1]]` is the prefix at
    /// depth `d` (depth 1 = first component, depth N = full path).
    pub prefix_ends: Box<[usize]>,
}

impl ActivityPath {
    /// Parse and normalize a relative path, computing prefix boundaries
    /// from slash positions.  Returns `None` for empty, absolute, or
    /// invalid paths.
    pub fn parse(path: &str) -> Option<Self> {
        if path.is_empty() {
            return Some(ActivityPath {
                relative: Box::from(""),
                prefix_ends: Box::from([]),
            });
        }
        // Reject absolute and trivial paths
        if path.starts_with('/') || path.contains("//") {
            return None;
        }
        let mut ends = Vec::new();
        for (i, b) in path.bytes().enumerate() {
            if b == b'/' {
                ends.push(i);
            }
        }
        // Also record the full length as the last prefix end
        ends.push(path.len());
        Some(ActivityPath {
            relative: Box::from(path),
            prefix_ends: ends.into(),
        })
    }

    /// Returns the number of components (depth) of this path.
    pub fn depth(&self) -> usize {
        self.prefix_ends.len()
    }
}

/// Intensity level conveyed to the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentIntensity {
    Revealing,
    Full,
    Fading,
}

/// Immutable frame returned per active leaf by `DeploymentAnimator::frame_at`.
#[derive(Debug, Clone)]
pub struct DeploymentFrame {
    pub path: Box<str>,
    pub event_type: ActivityEventType,
    pub visible_depth: usize,
    pub intensity: DeploymentIntensity,
}

// ── Active Deployment ─────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct ActiveDeployment {
    path: ActivityPath,
    event_type: ActivityEventType,
    source: ActivitySource,
    started_at: Instant,
    last_event_at: Instant,
}

#[derive(Debug, Clone)]
struct QueuedDeployment {
    path: ActivityPath,
    event_type: ActivityEventType,
    source: ActivitySource,
    enqueued_at: Instant,
}

/// Bounded, single-active + FIFO-pending deployment animator.
/// Drives stage transitions deterministically from elapsed time.
pub struct DeploymentAnimator {
    active: Vec<ActiveDeployment>,
    pending: VecDeque<QueuedDeployment>,
}

impl DeploymentAnimator {
    const MAX_ACTIVE: usize = 8;
    const MAX_PENDING: usize = 16;
    const MAX_QUEUE_AGE: Duration = Duration::from_secs(2);
    const REVEAL_INTERVAL: Duration = Duration::from_millis(100);
    const HOLD_DURATION: Duration = Duration::from_millis(700);
    const FADE_DURATION: Duration = Duration::from_millis(400);
    const MAX_REVEAL_TICKS: u8 = 8;

    pub fn new() -> Self {
        DeploymentAnimator {
            active: Vec::with_capacity(Self::MAX_ACTIVE),
            pending: VecDeque::with_capacity(Self::MAX_PENDING),
        }
    }

    /// Enqueue an activity event for animation.  Coalesces same-path events
    /// within the coalesce window: during reveal it updates metadata without
    /// restarting, during hold/fade it returns to full hold, and in the
    /// pending queue it replaces in place without changing order.
    pub fn enqueue_at(&mut self, event: &ActivityEvent, source: ActivitySource, now: Instant) {
        let Some(ap) = ActivityPath::parse(&event.path) else {
            return;
        };

        // Check active deployments for coalescing
        for ad in &mut self.active {
            if *ad.path.relative == *ap.relative {
                // Same path: update metadata
                ad.event_type = event.event_type;
                ad.source = source;
                ad.last_event_at = now;
                // If in hold/fade, restart hold by resetting started_at
                let elapsed = now.saturating_duration_since(ad.started_at);
                let reveal_time_ms = (ad.path.depth() as u8).min(Self::MAX_REVEAL_TICKS) as u32
                    * Self::REVEAL_INTERVAL.as_millis() as u32;
                let elapsed_ms = elapsed.as_millis() as u32;
                if elapsed_ms >= reveal_time_ms {
                    // Currently in hold or fade; move started_at forward to put us at hold start
                    ad.started_at = now - Duration::from_millis(reveal_time_ms as u64);
                }
                // During reveal, just update metadata without changing timing
                return;
            }
        }

        // Check pending queue for coalescing
        for pd in &mut self.pending {
            if *pd.path.relative == *ap.relative {
                pd.event_type = event.event_type;
                pd.source = source;
                pd.enqueued_at = now;
                return;
            }
        }

        // New unique path: queue it
        if self.pending.len() >= Self::MAX_PENDING {
            self.pending.pop_front();
        }

        self.pending.push_back(QueuedDeployment {
            path: ap,
            event_type: event.event_type,
            source,
            enqueued_at: now,
        });
    }

    /// Returns the current deployment frames derived from elapsed time.
    /// Promote pending into free active slots in receive order. Discard
    /// stale pending older than MAX_QUEUE_AGE.
    pub fn frame_at(&mut self, now: Instant, animation_enabled: bool) -> Vec<DeploymentFrame> {
        // Prune stale pending
        self.pending
            .retain(|pd| now.duration_since(pd.enqueued_at) < Self::MAX_QUEUE_AGE);

        // Promote pending to fill free active slots
        while self.active.len() < Self::MAX_ACTIVE {
            if let Some(pd) = self.pending.pop_front() {
                self.active.push(ActiveDeployment {
                    path: pd.path,
                    event_type: pd.event_type,
                    source: pd.source,
                    started_at: now,
                    last_event_at: now,
                });
            } else {
                break;
            }
        }

        // Compute frames and expire done deployments
        let mut frames = Vec::with_capacity(self.active.len());
        self.active.retain(|ad| {
            let elapsed = now.saturating_duration_since(ad.started_at);
            let depth = ad.path.depth();
            let reveal_ticks = (depth as u8).min(Self::MAX_REVEAL_TICKS);
            let reveal_time_ms = reveal_ticks as u32 * Self::REVEAL_INTERVAL.as_millis() as u32;
            let hold_end_ms = reveal_time_ms + Self::HOLD_DURATION.as_millis() as u32;
            let fade_end_ms = hold_end_ms + Self::FADE_DURATION.as_millis() as u32;

            let elapsed_ms = elapsed.as_millis() as u32;

            // Determine expiry first regardless of animation_enabled
            let expired = elapsed_ms >= fade_end_ms;

            let (visible_depth, intensity) = if expired {
                return false; // remove from active
            } else if !animation_enabled {
                // Animation disabled: show fully deployed immediately
                (depth, DeploymentIntensity::Full)
            } else if elapsed_ms < reveal_time_ms {
                // Revealing; time zero is root-only
                let edges_per_tick = depth.div_ceil(reveal_ticks as usize);
                let tick = elapsed_ms / Self::REVEAL_INTERVAL.as_millis() as u32;
                // visible_depth=0 at time zero (tick=0), min 1 revealed at first boundary
                let revealed_edges = (tick as usize * edges_per_tick).min(depth);
                (revealed_edges, DeploymentIntensity::Revealing)
            } else if elapsed_ms < hold_end_ms {
                (depth, DeploymentIntensity::Full)
            } else {
                (depth, DeploymentIntensity::Fading)
            };

            frames.push(DeploymentFrame {
                path: ad.path.relative.clone(),
                event_type: ad.event_type,
                visible_depth,
                intensity,
            });
            true
        });

        frames
    }

    /// Returns true while any path is active or queued for animation.
    pub fn is_moving(&self) -> bool {
        !self.active.is_empty() || !self.pending.is_empty()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

impl Default for DeploymentAnimator {
    fn default() -> Self {
        Self::new()
    }
}

// ── Recent Activity Tracker ────────────────────────────────────────────────

/// Bounded, centralized tracker of recent memory activity. Maintains a
/// single map of path -> activity state. Repeated access to the same path
/// refreshes its timestamp. Does not create duplicate entries.
///
/// All operations use monotonic time (Instant) for animation and expiry.
/// No per-dot timers or tasks.
#[derive(Debug, Clone)]
pub struct RecentActivityTracker {
    /// Bounded map of path -> activity state
    states: BTreeMap<String, ActivityState>,
    /// Parent-child relationship: parent path -> set of child paths
    parent_children: BTreeMap<String, BTreeSet<String>>,
    /// Configuration
    config: ActivityConfig,
    /// Maximum number of tracked entries
    max_entries: usize,
    /// Monotonic base for deterministic blink phase
    start_time: Instant,
}

impl RecentActivityTracker {
    /// Creates a new tracker with default config and capacity.
    pub fn new() -> Self {
        RecentActivityTracker {
            states: BTreeMap::new(),
            parent_children: BTreeMap::new(),
            config: ActivityConfig::default(),
            max_entries: 1000,
            start_time: Instant::now(),
        }
    }

    /// Creates a new tracker with the given config.
    pub fn with_config(config: ActivityConfig) -> Self {
        RecentActivityTracker {
            states: BTreeMap::new(),
            parent_children: BTreeMap::new(),
            config,
            max_entries: 1000,
            start_time: Instant::now(),
        }
    }

    /// Records an activity event.
    pub fn record_event(&mut self, event: ActivityEvent) {
        let path = event.path.clone();
        let namespace = event.namespace.clone();
        let timestamp = event.timestamp;
        let event_type = event.event_type;

        if self.states.len() >= self.max_entries {
            if let Some(oldest) = self.find_oldest() {
                self.states.remove(&oldest);
            }
        }

        match self.states.get_mut(&path) {
            Some(state) => {
                state.last_access = timestamp;
                state.event_type = event_type;
                if event_type == ActivityEventType::Read {
                    state.last_read = Some(timestamp);
                }
            }
            None => {
                self.states
                    .insert(path.clone(), ActivityState::new(event_type, timestamp));
            }
        }

        let parts: Vec<&str> = path.split('/').collect();
        for i in 1..parts.len() {
            let ancestor = parts[..i].join("/");
            self.parent_children
                .entry(ancestor)
                .or_default()
                .insert(path.clone());
        }

        if !namespace.is_empty() && namespace != path {
            self.states
                .entry(namespace.clone())
                .and_modify(|s| {
                    s.last_access = timestamp;
                    s.event_type = event_type;
                    if event_type == ActivityEventType::Read {
                        s.last_read = Some(timestamp);
                    }
                })
                .or_insert_with(|| ActivityState::new(event_type, timestamp));
        }
    }

    pub fn indicator_for(&self, path: &str, now: Instant) -> ActivityIndicator {
        let Some(state) = self.states.get(path) else {
            return self.aggregated_indicator(path, now);
        };
        let elapsed = now.duration_since(state.last_access);
        let strong_dur = Duration::from_secs(self.config.strong_window_secs);
        let dim_dur = Duration::from_secs(self.config.dim_window_secs);

        if elapsed < strong_dur {
            let phase = self.blink_phase(now);
            ActivityIndicator::Strong(phase)
        } else if elapsed < dim_dur {
            ActivityIndicator::Dim
        } else {
            self.aggregated_indicator(path, now)
        }
    }

    fn aggregated_indicator(&self, path: &str, now: Instant) -> ActivityIndicator {
        let children = match self.parent_children.get(path) {
            Some(c) => c,
            None => return ActivityIndicator::None,
        };
        for child in children {
            if let Some(state) = self.states.get(child) {
                let elapsed = now.duration_since(state.last_access);
                let dim_dur = Duration::from_secs(self.config.dim_window_secs);
                if elapsed < dim_dur {
                    let phase = self.blink_phase(now);
                    return ActivityIndicator::Aggregated(phase);
                }
            }
        }
        ActivityIndicator::None
    }

    fn blink_phase(&self, now: Instant) -> BlinkPhase {
        let elapsed_ms = now.saturating_duration_since(self.start_time).as_millis() as u64;
        let cycle_half = self.config.blink_interval_ms / 2;
        if cycle_half > 0 && (elapsed_ms / cycle_half).is_multiple_of(2) {
            BlinkPhase::Visible
        } else {
            BlinkPhase::Hidden
        }
    }

    pub fn current_blink_phase(&self) -> BlinkPhase {
        self.blink_phase(Instant::now())
    }

    pub fn expire_stale(&mut self) {
        let now = Instant::now();
        let dim_dur = Duration::from_secs(self.config.dim_window_secs);
        self.states
            .retain(|_, state| now.duration_since(state.last_access) < dim_dur);
        self.parent_children.retain(|_, children| {
            children.retain(|child| self.states.contains_key(child));
            !children.is_empty()
        });
    }

    /// Returns true when no tracked path remains.
    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    pub fn active_count(&self) -> usize {
        let now = Instant::now();
        let strong_dur = Duration::from_secs(self.config.strong_window_secs);
        self.states
            .values()
            .filter(|s| now.duration_since(s.last_access) < strong_dur)
            .count()
    }

    fn find_oldest(&self) -> Option<String> {
        self.states
            .iter()
            .min_by(|(_, a), (_, b)| a.last_access.cmp(&b.last_access))
            .map(|(k, _)| k.clone())
    }
}

impl Default for RecentActivityTracker {
    fn default() -> Self {
        Self::new()
    }
}

pub const ACTIVITY_ORANGE_ANSI_256: u8 = 208;
pub const ACTIVITY_ORANGE_DIM_ANSI_256: u8 = 130;

/// Returns true if the terminal supports true color based on COLORTERM env.
pub fn supports_true_color() -> bool {
    std::env::var("COLORTERM")
        .map(|v| v.contains("truecolor") || v.contains("24bit"))
        .unwrap_or(false)
}

#[cfg(test)]
mod recent_activity_tests {
    use super::*;

    #[test]
    fn later_write_does_not_erase_last_read_time() {
        let mut tracker = RecentActivityTracker::new();
        let read_at = Instant::now();
        tracker.record_event(ActivityEvent {
            event_type: ActivityEventType::Read,
            path: "projects/example/RECORD".to_string(),
            namespace: String::new(),
            timestamp: read_at,
        });
        tracker.record_event(ActivityEvent {
            event_type: ActivityEventType::Write,
            path: "projects/example/RECORD".to_string(),
            namespace: String::new(),
            timestamp: read_at + Duration::from_secs(1),
        });

        let state = tracker.states.get("projects/example/RECORD").unwrap();
        assert_eq!(state.event_type, ActivityEventType::Write);
        assert_eq!(state.last_read, Some(read_at));
    }
}
