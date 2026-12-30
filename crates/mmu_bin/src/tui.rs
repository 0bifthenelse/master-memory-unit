use crate::activity::{
    ActivityConfig, ActivitySource, BlinkPhase, DeploymentAnimator, RecentActivityTracker,
};
use crate::tui::topology::Side;
use crate::tui_state::TuiState;
use crate::watcher::{MemoryWatcher, WatcherReducer};
use mmu_core::activity_bus::ActivitySubscriber;
use mmu_core::index::regenerate_index;
use mmu_core::path_policy::PathPolicy;
use mmu_core::persistent::MemoryStore;
use mmu_core::{ActivityEvent, ActivityEventType};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

/// Configuration for the brain TUI.
#[derive(Debug, Clone)]
pub struct TuiConfig {
    pub blink_interval_ms: u64,
    pub strong_window_secs: u64,
    pub dim_window_secs: u64,
    pub animation_enabled: bool,
    pub filter: Option<String>,
}

impl Default for TuiConfig {
    fn default() -> Self {
        TuiConfig {
            blink_interval_ms: 550,
            strong_window_secs: 5,
            dim_window_secs: 15,
            animation_enabled: true,
            filter: None,
        }
    }
}

/// Application state for the brain TUI, combining the tree navigation state
/// with activity tracking, filesystem watching, and configuration.
pub struct TuiApp {
    /// Tree navigation state
    pub tree: TuiState,
    /// Memory store
    pub store: MemoryStore,
    /// Path policy for exclusion checks
    pub policy: PathPolicy,
    /// Recent activity tracker
    pub activity: RecentActivityTracker,
    /// Filesystem watcher
    pub watcher: Option<MemoryWatcher>,
    /// Activity subscriber (Unix datagram bus from MCP)
    pub activity_subscriber: Option<ActivitySubscriber>,
    /// Whether the MCP activity trace bus is available
    pub trace_available: bool,
    /// Persistent canonical top-level path to Side assignment across frames.
    pub side_assignments: BTreeMap<String, Side>,
    /// Watcher event reducer (debounces + classifies fs events)
    pub watcher_reducer: WatcherReducer,
    /// Deployment animator (branch animation state)
    pub animator: DeploymentAnimator,
    /// Configuration
    pub config: TuiConfig,
    /// Current filter text
    pub filter_text: String,
    /// Whether the detail panel is showing
    pub show_detail: bool,
    /// Scroll offset for the tree panel (ensures selection stays visible)
    /// Whether the help panel is showing
    pub show_help: bool,
    /// Zoom level (1 = default, higher = more detail)
    pub zoom_level: u32,
    /// Error notification message
    pub notification: Option<String>,
    /// When the notification was set
    pub notification_time: Instant,
    /// Total indexed memories (from stats, cached)
    pub total_memories: u64,
    /// Total indexed content bytes (excluding unit directory)
    pub total_bytes: u64,
    /// Number of visible nodes after filtering
    pub visible_count: usize,
    /// Whether the live filesystem watcher is operational
    pub live_available: bool,
}

impl TuiApp {
    /// Create a new TUI application state.
    pub fn new(store: MemoryStore, policy: PathPolicy, config: TuiConfig) -> Self {
        let tree = TuiState::open(&store);
        let total_memories = Self::compute_total_memories(&store, &policy);
        let total_bytes = Self::compute_total_bytes(&store, &policy);
        let visible_count = tree.entries.len();

        TuiApp {
            tree,
            store,
            policy,
            activity: RecentActivityTracker::with_config(ActivityConfig {
                blink_interval_ms: config.blink_interval_ms,
                strong_window_secs: config.strong_window_secs,
                dim_window_secs: config.dim_window_secs,
            }),
            watcher: None,
            activity_subscriber: None,
            watcher_reducer: WatcherReducer::new(200),
            side_assignments: BTreeMap::new(),
            animator: DeploymentAnimator::new(),
            config,
            filter_text: String::new(),
            show_detail: true,
            show_help: false,
            zoom_level: 1,
            notification: None,
            notification_time: Instant::now(),
            total_memories,
            total_bytes,
            visible_count,
            live_available: false,
            trace_available: false,
        }
    }

    /// Compute total indexed memories excluding the reserved unit directory.
    fn compute_total_memories(store: &MemoryStore, _policy: &PathPolicy) -> u64 {
        if let Ok(index) = regenerate_index(store, Path::new("")) {
            let mut count = index.recursive_memory_count;
            if store.root().join("unit").join("INDEX").exists() {
                if let Ok(unit_index) = regenerate_index(store, Path::new("unit")) {
                    count = count.saturating_sub(unit_index.recursive_memory_count);
                }
            }
            count
        } else {
            0
        }
    }

    /// Compute total content bytes excluding the reserved unit directory.
    fn compute_total_bytes(store: &MemoryStore, _policy: &PathPolicy) -> u64 {
        if let Ok(index) = regenerate_index(store, Path::new("")) {
            let mut bytes = index.recursive_bytes;
            if store.root().join("unit").join("INDEX").exists() {
                if let Ok(unit_index) = regenerate_index(store, Path::new("unit")) {
                    bytes = bytes.saturating_sub(unit_index.recursive_bytes);
                }
            }
            bytes
        } else {
            0
        }
    }

    /// Process pending activity events from the subscriber bus as a batch.
    /// Polls at most 64 events per tick to keep the render loop responsive.
    pub fn drain_activity_events(&mut self) {
        if let Some(ref mut sub) = self.activity_subscriber {
            // The TUI only tracks single-shot "recently accessed" activity;
            // operation-lifecycle Start/Complete events (consumed by the Qt
            // frontend's `RootActivityTracker`) are not yet wired here.
            let events: Vec<ActivityEvent> = sub
                .poll(64)
                .into_iter()
                .filter_map(|wire| match wire {
                    mmu_core::activity_bus::ActivityWireEvent::Single(ev) => Some(ev),
                    _ => None,
                })
                .collect();
            if !events.is_empty() {
                let topology_dirty = events.iter().any(|e| {
                    matches!(
                        e.event_type,
                        ActivityEventType::Write | ActivityEventType::Delete
                    )
                });
                self.ingest_activity_batch(events, ActivitySource::Mcp, topology_dirty);
            }
        }
        // Also drain watcher events (filesystem mutations outside MCP)
        self.drain_watcher_events();
    }

    /// Sole ingress for any activity event. Validates, records in the
    /// activity tracker for visual indicators, and feeds the deployment
    /// animator. Never mutates TuiState.
    pub fn ingest_activity_at(
        &mut self,
        event: ActivityEvent,
        source: ActivitySource,
        _now: Instant,
    ) {
        // Path-level validation via PathPolicy
        let path = std::path::Path::new(&event.path);
        if !event.path.is_empty() && !self.policy.should_watch_event(path) {
            return;
        }
        self.animator.enqueue_at(&event, source, _now);
        self.activity.record_event(event);
    }

    /// Batch ingress: ingests every event through `ingest_activity_at`, then
    /// calls `refresh_tree` exactly once when `topology_dirty` is true or the
    /// batch contains a Write or Delete event. Coalesces multiple topology
    /// changes into a single refresh.
    pub fn ingest_activity_batch(
        &mut self,
        events: Vec<ActivityEvent>,
        source: ActivitySource,
        topology_dirty: bool,
    ) {
        let has_topology_change = topology_dirty
            || events.iter().any(|e| {
                matches!(
                    e.event_type,
                    ActivityEventType::Write | ActivityEventType::Delete
                )
            });
        let now = Instant::now();
        for ev in events {
            self.ingest_activity_at(ev, source, now);
        }
        if has_topology_change {
            self.refresh_tree();
        }
    }

    /// Attempt to bind the activity subscriber for receiving MCP trace
    /// events. Sets `trace_available = true` on success, false on failure.
    pub fn enable_activity_bus(&mut self) {
        match ActivitySubscriber::bind(&self.store) {
            Ok(subscriber) => {
                self.activity_subscriber = Some(subscriber);
                self.trace_available = true;
            }
            Err(_) => {
                self.trace_available = false;
            }
        }
    }

    /// Attempt to start the live filesystem watcher. Stores the watcher and
    /// sets `live_available = true` on success; leaves `live_available = false`
    /// on failure so manual `r` refresh remains operational.
    /// Attempt to start the live filesystem watcher. Stores the watcher and
    /// sets `live_available = true` on success; leaves `live_available = false`
    /// on failure so manual `r` refresh remains operational.
    pub fn enable_watcher(&mut self) {
        match MemoryWatcher::start(&self.store, self.policy.clone()) {
            Ok(watcher) => {
                self.watcher = Some(watcher);
                self.live_available = true;
            }
            Err(_) => {
                self.live_available = false;
            }
        }
    }

    /// Process watcher events through the reducer and then through a batched
    /// ingress that coalesces a single tree refresh for topology changes.
    ///
    /// Notify delivers absolute paths (e.g. `/master/memory/samples/tui/REC`)
    /// but the activity tracker, animator (`ActivityPath::parse`), and tree
    /// nodes all expect relative paths (`samples/tui/REC`).  We strip the
    /// memory-root prefix here so that activity indicators match tree entries
    /// and `ActivityPath::parse` does not reject absolute paths.
    pub fn drain_watcher_events(&mut self) {
        if let Some(ref mut watcher) = self.watcher {
            let raw = watcher.poll_events();
            for event in raw {
                self.watcher_reducer.push(event);
            }
        }
        let (mut reduced, topology_dirty) = self.watcher_reducer.drain_reduced();
        for event in &mut reduced {
            // Convert absolute watcher paths to relative for tracker/animator
            let abs = std::path::Path::new(&event.path);
            if let Some(rel) = self.policy.relative_to_root(abs) {
                event.path = rel.to_string_lossy().to_string();
            }
            let abs_ns = std::path::Path::new(&event.namespace);
            if let Some(rel_ns) = self.policy.relative_to_root(abs_ns) {
                event.namespace = rel_ns.to_string_lossy().to_string();
            }
        }
        if !reduced.is_empty() || topology_dirty {
            self.ingest_activity_batch(reduced, ActivitySource::Filesystem, topology_dirty);
        }
    }

    /// Set a notification message that auto-expires after 5 seconds.
    pub fn set_notification(&mut self, msg: String) {
        self.notification = Some(msg);
        self.notification_time = Instant::now();
    }

    /// Check if the current notification has expired.
    pub fn check_notification_expiry(&mut self) {
        if self.notification.is_some() && self.notification_time.elapsed().as_secs() > 5 {
            self.notification = None;
        }
    }

    /// Returns the current blink phase based on global monotonic time.
    pub fn current_blink_phase(&self) -> BlinkPhase {
        self.activity.current_blink_phase()
    }

    /// Refresh the tree from the store, preserving expansion and selection.
    pub fn refresh_tree(&mut self) {
        let expanded = self.tree.expanded_paths();
        let sel = self.tree.selected_path_str().map(|s| s.to_string());
        let filter = self.config.filter.as_deref();
        self.tree = TuiState::reopen(&self.store, &expanded, filter);
        // Restore selection by path
        if let Some(ref path) = sel {
            if let Some(idx) = self.tree.entries.iter().position(|e| e.path == *path) {
                self.tree.selected = idx;
                self.tree.selected_path = Some(path.clone());
            }
        }
        self.visible_count = self.tree.visible.len();
        self.total_memories = Self::compute_total_memories(&self.store, &self.policy);
        self.total_bytes = Self::compute_total_bytes(&self.store, &self.policy);
    }

    /// Apply a filter to the tree entries.
    pub fn apply_filter(&mut self, filter: &str) {
        self.filter_text = filter.to_string();
        let filter_opt = if filter.is_empty() {
            None
        } else {
            Some(filter.to_string())
        };
        self.config.filter = filter_opt.clone();

        let expanded = self.tree.expanded_paths();
        self.tree = TuiState::reopen(&self.store, &expanded, filter_opt.as_deref());
        self.visible_count = self.tree.visible.len();
    }
}

pub(crate) mod inspector;
#[cfg(test)]
mod tests;
pub(crate) mod topology;
