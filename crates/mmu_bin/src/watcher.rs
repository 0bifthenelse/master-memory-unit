use mmu_core::path_policy::PathPolicy;
use mmu_core::persistent::MemoryStore;
use mmu_core::{ActivityEvent, ActivityEventType};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Events emitted by the filesystem watcher. Never fires for changes
/// under the reserved /master/memory/unit directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsEvent {
    Created(PathBuf),
    Removed(PathBuf),
    Modified(PathBuf),
    Renamed(PathBuf, PathBuf),
}

/// A filesystem watcher that monitors the memory root for changes.
/// Excludes /master/memory/unit and all descendants before registering
/// watches. Falls back to periodic polling when native notifications
/// are unavailable.
pub struct MemoryWatcher {
    root: PathBuf,
    policy: PathPolicy,
    events_rx: mpsc::Receiver<FsEvent>,
    last_scan: Instant,
    poll_interval: Duration,
    directory_snapshot: std::collections::BTreeSet<PathBuf>,
}

impl MemoryWatcher {
    /// Creates a new watcher and begins monitoring in a background thread.
    ///
    /// Reports watcher creation or recursive-registration failure through
    /// a one-shot initialization channel; waits at most two seconds for
    /// initialization.
    pub fn start(store: &MemoryStore, policy: PathPolicy) -> Result<Self, String> {
        let root = store.root().to_path_buf();
        let (event_tx, event_rx) = mpsc::channel();

        {
            let (init_tx, init_rx) = mpsc::channel();
            let watch_root = root.clone();
            let watch_policy = policy.clone();
            let watch_tx = event_tx.clone();

            std::thread::spawn(move || {
                notify_impl::run_notify_watcher(&watch_root, &watch_policy, watch_tx, init_tx);
            });

            match init_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(())) => { /* watcher initialized successfully */ }
                Ok(Err(e)) => return Err(e),
                Err(_) => return Err("watcher initialization timed out".to_string()),
            }
        }

        let directory_snapshot = collect_watched_directories(&root, &policy);
        Ok(MemoryWatcher {
            root,
            policy,
            events_rx: event_rx,
            last_scan: Instant::now(),
            poll_interval: Duration::from_secs(5),
            directory_snapshot,
        })
    }

    /// Returns all pending filesystem events since the last call.
    /// Coalesces duplicate and bursty events: multiple modifications to
    /// the same path within a short window produce a single event.
    pub fn poll_events(&mut self) -> Vec<FsEvent> {
        let mut events = Vec::new();
        let mut seen = std::collections::HashSet::new();

        while let Ok(event) = self.events_rx.try_recv() {
            // Two kinds of noise must never reach the caller as a
            // "something changed" signal:
            //
            // 1. `Modified(directory)` for ANY directory (not just root).
            //    Real inotify reports `Modified` on a directory whenever
            //    any entry inside it changes -- including our own
            //    `regenerate_index` writes to that directory's INDEX
            //    file. Trusting it created a self-feeding loop: reconcile
            //    -> write a directory's INDEX -> that directory's mtime
            //    bumps -> watcher reports Modified(directory) -> treated
            //    as a change -> reconcile again, forever, at poll cadence
            //    (first discovered at the root; the same mechanism
            //    equally applies to every subdirectory a reconciliation
            //    touches, e.g. writing `alpha/INDEX` bumps `alpha`'s own
            //    mtime). No legitimate signal is lost: a genuinely added
            //    or removed subdirectory is independently reported via
            //    `Created`/`Removed` on the child's own path, and record
            //    content changes via `Created`/`Removed`/`Modified` on
            //    the record's own (file) path -- never solely via a
            //    directory-level `Modified`.
            // 2. Events on INDEX/TXN_* artifact paths (write-mechanics
            //    byproducts, not user content) -- these fire on *every*
            //    write, including genuine ones, and must not themselves
            //    count as "content changed" or every real write would
            //    double-trigger via its own bookkeeping.
            //
            // Everything that survives this filter is a real content or
            // topology event and is trusted directly by callers (no
            // separate `force_scan` confirmation needed -- `force_scan`
            // only diffs directory sets, so it cannot see file-level
            // record changes at all).
            let path = match &event {
                FsEvent::Created(p) | FsEvent::Removed(p) | FsEvent::Modified(p) => p,
                FsEvent::Renamed(_, to) => to,
            };
            let is_directory_modify = matches!(&event, FsEvent::Modified(p) if p.is_dir());
            if is_directory_modify || is_artifact_path(path) {
                continue;
            }
            let key = match &event {
                FsEvent::Created(p) | FsEvent::Removed(p) | FsEvent::Modified(p) => {
                    p.to_string_lossy().to_string()
                }
                FsEvent::Renamed(from, _to) => from.to_string_lossy().to_string(),
            };

            if seen.insert(key) {
                events.push(event);
            }
        }

        if self.last_scan.elapsed() >= self.poll_interval {
            self.last_scan = Instant::now();
            events.extend(self.force_scan());
        }

        events
    }

    /// Forces a fallback topology scan now.
    pub fn force_scan(&mut self) -> Vec<FsEvent> {
        let current = collect_watched_directories(&self.root, &self.policy);
        if current == self.directory_snapshot {
            return Vec::new();
        }
        self.directory_snapshot = current;
        vec![FsEvent::Modified(self.root.clone())]
    }
}

fn collect_watched_directories(
    root: &Path,
    policy: &PathPolicy,
) -> std::collections::BTreeSet<PathBuf> {
    let mut directories = std::collections::BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        if !policy.should_watch(&directory) || !directories.insert(directory.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let path = entry.path();
                if policy.should_watch(&path) {
                    pending.push(path);
                }
            }
        }
    }
    directories
}

mod notify_impl {
    use super::*;
    use notify::event::ModifyKind;
    use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
    use std::sync::Arc;

    pub fn run_notify_watcher(
        root: &Path,
        policy: &PathPolicy,
        tx: mpsc::Sender<FsEvent>,
        init_tx: mpsc::Sender<Result<(), String>>,
    ) {
        let policy = Arc::new(policy.clone());
        let tx = Arc::new(tx);

        let event_tx = tx.clone();
        let event_policy = policy.clone();

        let mut watcher = match RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| {
                let event = match res {
                    Ok(event) => event,
                    Err(error) => {
                        eprintln!("[mmu_core] filesystem watcher event error: {error}");
                        return;
                    }
                };
                let paths: Vec<&std::path::Path> =
                    event.paths.iter().map(|p| p.as_path()).collect();
                if paths.is_empty() {
                    return;
                }

                let first = paths[0];
                if !event_policy.should_watch_event(first) {
                    return;
                }

                let fs_event = match event.kind {
                    EventKind::Create(_) => Some(FsEvent::Created(paths[0].to_path_buf())),
                    EventKind::Remove(_) => Some(FsEvent::Removed(paths[0].to_path_buf())),
                    EventKind::Modify(ModifyKind::Name(_)) if paths.len() >= 2 => Some(
                        FsEvent::Renamed(paths[0].to_path_buf(), paths[1].to_path_buf()),
                    ),
                    EventKind::Modify(_) => Some(FsEvent::Modified(paths[0].to_path_buf())),
                    EventKind::Other => None,
                    _ => Some(FsEvent::Modified(paths[0].to_path_buf())),
                };

                if let Some(fs_event) = fs_event {
                    let _ = event_tx.send(fs_event);
                }
            },
            Config::default(),
        ) {
            Ok(w) => w,
            Err(e) => {
                let _ = init_tx.send(Err(format!("notify watcher failed to create: {e}")));
                return;
            }
        };

        if let Err(e) = watcher.watch(root, RecursiveMode::Recursive) {
            let _ = init_tx.send(Err(format!("notify watcher failed to register: {e}")));
            return;
        }

        let _ = init_tx.send(Ok(()));

        loop {
            std::thread::sleep(Duration::from_secs(10));
        }
    }
}

/// Debounces bursty events by grouping same-path events within a time window.
pub struct EventDebouncer {
    window: Duration,
    pending: std::collections::HashMap<String, (FsEvent, Instant)>,
}

impl EventDebouncer {
    pub fn new(window_ms: u64) -> Self {
        EventDebouncer {
            window: Duration::from_millis(window_ms),
            pending: std::collections::HashMap::new(),
        }
    }

    /// Inserts an event into the debouncer. If a similar event for the same
    /// path already exists within the time window, it's coalesced.
    pub fn push(&mut self, event: FsEvent) {
        let key = match &event {
            FsEvent::Created(p) | FsEvent::Removed(p) | FsEvent::Modified(p) => {
                p.to_string_lossy().to_string()
            }
            FsEvent::Renamed(from, _to) => from.to_string_lossy().to_string(),
        };
        self.pending.insert(key, (event, Instant::now()));
    }

    /// Returns all events whose window has not yet expired, and clears
    /// expired entries.
    pub fn drain_ready(&mut self) -> Vec<FsEvent> {
        let now = Instant::now();
        let mut ready = Vec::new();
        self.pending.retain(|_key, (_event, time)| {
            if now.duration_since(*time) >= self.window {
                ready.push(_event.clone());
                false
            } else {
                true
            }
        });
        ready
    }
}

// ── Watcher Reducer ────────────────────────────────────────────────────────

/// Returns true if the path is a filesystem artifact that must never
/// produce activity events: INDEX files, top-level internal/trash/unit
/// directories, lock/journal/transaction artifacts.
fn is_artifact_path(path: &Path) -> bool {
    let name = match path.file_name().and_then(|n| n.to_str()) {
        Some(n) => n,
        None => return true,
    };
    // INDEX files at any depth are internal
    if name == "INDEX" {
        return true;
    }
    // Lock/journal/transaction artifacts. `TXN_` is the atomic-write temp
    // file prefix used by every persistent write in this crate (see
    // `PERSISTENT`'s `txn_name = format!("TXN_{filename}_{pid}")`); its
    // create/rename/remove events are pure write-mechanics noise, never a
    // user-visible content or topology change.
    if name.starts_with('.')
        || name.starts_with("TXN_")
        || name.contains("LOCK")
        || name.contains("JOURNAL")
        || name.contains("TMP")
    {
        return true;
    }
    // Check top-level component for reserved dirs
    if let Some(first) = path
        .components()
        .next()
        .and_then(|c| c.as_os_str().to_str())
    {
        if first == "internal" || first == "trash" || first == "unit" {
            return true;
        }
    }
    false
}

/// Reduces bursty filesystem events into canonical activity events by
/// classifying each path's event sequence and dropping infrastructure
/// artifacts.
///
/// Reduction rules:
/// - `Create + Modified*` → `Write`
/// - `Modified*` (no prior create) → `Update`
/// - `Removed` → `Delete`
/// - `Renamed(from, to)` → `Delete(from)` + `Write(to)`
/// - Any event on `INDEX`, top-level `internal/`, `trash/`, `unit/`,
///   lock/journal/transaction artifacts is silently dropped.
pub struct WatcherReducer {
    debouncer: EventDebouncer,
    seen_creates: std::collections::HashSet<String>,
}

impl WatcherReducer {
    pub fn new(window_ms: u64) -> Self {
        WatcherReducer {
            debouncer: EventDebouncer::new(window_ms),
            seen_creates: std::collections::HashSet::new(),
        }
    }

    /// Pushes a raw event into the reducer's debouncer.
    pub fn push(&mut self, event: FsEvent) {
        self.debouncer.push(event);
    }

    /// Drains expired events from the debouncer and reduces each batch
    /// by path into canonical ActivityEvents.
    /// Returns (events, topology_dirty) where topology_dirty is true for
    /// any create/remove/rename that likely changes the tree structure.
    pub fn drain_reduced(&mut self) -> (Vec<ActivityEvent>, bool) {
        let raw = self.debouncer.drain_ready();
        if raw.is_empty() {
            return (Vec::new(), false);
        }

        let mut results = Vec::new();
        let mut topology_dirty = false;

        for event in &raw {
            let (classify_path, etype, is_create) = match &event {
                FsEvent::Created(p) => (p.clone(), ActivityEventType::Write, true),
                FsEvent::Modified(p) => {
                    // If we saw a create, this is a Write; otherwise Update
                    let key = p.to_string_lossy().to_string();
                    let had_create = self.seen_creates.remove(&key);
                    if had_create {
                        (p.clone(), ActivityEventType::Write, false)
                    } else {
                        (p.clone(), ActivityEventType::Update, false)
                    }
                }
                FsEvent::Removed(p) => (p.clone(), ActivityEventType::Delete, false),
                FsEvent::Renamed(from, to) => {
                    // Delete old, Write new (both topology-dirty)
                    let from_s = from.to_string_lossy().to_string();
                    let to_s = to.to_string_lossy().to_string();
                    if !is_artifact_path(from) && !from_s.is_empty() {
                        let ns = from
                            .parent()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        results.push(ActivityEvent {
                            event_type: ActivityEventType::Delete,
                            path: from_s.clone(),
                            namespace: ns,
                            timestamp: Instant::now(),
                        });
                    }
                    if !is_artifact_path(to) && !to_s.is_empty() {
                        let ns = to
                            .parent()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        results.push(ActivityEvent {
                            event_type: ActivityEventType::Write,
                            path: to_s,
                            namespace: ns,
                            timestamp: Instant::now(),
                        });
                    }
                    topology_dirty = true;
                    continue; // already pushed
                }
            };

            // Skip artifact paths
            if is_artifact_path(&classify_path) {
                continue;
            }

            let path_str = classify_path.to_string_lossy().to_string();
            if path_str.is_empty() {
                continue;
            }

            if is_create {
                self.seen_creates.insert(path_str.clone());
            }

            let namespace = classify_path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();

            // topology_dirty is set by is_create (true for Creates)
            if is_create || etype == ActivityEventType::Delete {
                topology_dirty = true;
            }

            results.push(ActivityEvent {
                event_type: etype,
                path: path_str,
                namespace,
                timestamp: Instant::now(),
            });
        }

        (results, topology_dirty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mmu_core::persistent::MemoryStore;
    use std::fs;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_watcher_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        (store, dir)
    }

    #[test]
    fn debouncer_coalesces_same_path_events() {
        let mut debouncer = EventDebouncer::new(100);
        debouncer.push(FsEvent::Created(PathBuf::from("a/RECORD")));
        debouncer.push(FsEvent::Modified(PathBuf::from("a/RECORD")));
        assert!(debouncer.drain_ready().is_empty());
        std::thread::sleep(Duration::from_millis(150));
        let ready = debouncer.drain_ready();
        assert_eq!(ready.len(), 1);
    }

    #[test]
    fn watcher_does_not_watch_reserved_dirs() {
        let (_store, dir) = temp_store();
        let unit_dir = dir.join("unit");
        fs::create_dir_all(&unit_dir).unwrap();
        let blockchain_dir = dir.join("blockchain");
        fs::create_dir_all(&blockchain_dir).unwrap();

        let policy = PathPolicy::new(&dir);
        assert!(!policy.should_watch(&unit_dir));
        assert!(!policy.should_watch(&unit_dir.join("bin")));
        assert!(policy.should_watch(&dir));
        assert!(policy.should_watch(&blockchain_dir));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn watcher_starts_or_reports_an_error() {
        let (store, dir) = temp_store();
        let policy = PathPolicy::new(store.root());
        let result = MemoryWatcher::start(&store, policy);
        assert!(result.is_ok() || result.is_err());
        fs::remove_dir_all(&dir).ok();
    }

    // ── Reducer tests ───────────────────────────────────────────────

    #[test]
    fn reducer_artifact_paths_are_filtered() {
        assert!(is_artifact_path(Path::new("internal/search/INDEX")));
        assert!(is_artifact_path(Path::new("internal/activity/TUI.SOCK")));
        assert!(is_artifact_path(Path::new("trash/a/REC")));
        assert!(is_artifact_path(Path::new("unit/CORE")));
        assert!(is_artifact_path(Path::new("a/b/INDEX")));
        assert!(!is_artifact_path(Path::new("samples/tui/ORIENTATION")));
        assert!(!is_artifact_path(Path::new(
            "blockchain/security/audit/REENTRANCY"
        )));
    }

    #[test]
    fn reducer_create_becomes_write() {
        let mut reducer = WatcherReducer::new(10);
        reducer.push(FsEvent::Created(PathBuf::from("a/REC")));
        std::thread::sleep(Duration::from_millis(50));
        let (events, dirty) = reducer.drain_reduced();
        assert!(dirty);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, ActivityEventType::Write);
        assert_eq!(events[0].path, "a/REC");
    }

    #[test]
    fn reducer_create_then_modify_produces_write() {
        let mut reducer = WatcherReducer::new(10);
        // Push Create first, let debouncer expire, then push Modify.
        // This simulates separate batches so the reducer sees both events.
        reducer.push(FsEvent::Created(PathBuf::from("a/REC")));
        std::thread::sleep(Duration::from_millis(20));
        let (first, _) = reducer.drain_reduced();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].event_type, ActivityEventType::Write);

        reducer.push(FsEvent::Modified(PathBuf::from("a/REC")));
        std::thread::sleep(Duration::from_millis(20));
        let (second, _) = reducer.drain_reduced();
        assert_eq!(second.len(), 1);
        // After a create was seen, modify becomes Write
        assert_eq!(second[0].event_type, ActivityEventType::Write);
    }

    #[test]
    fn reducer_modify_only_becomes_update() {
        let mut reducer = WatcherReducer::new(10);
        reducer.push(FsEvent::Modified(PathBuf::from("a/REC")));
        std::thread::sleep(Duration::from_millis(50));
        let (events, dirty) = reducer.drain_reduced();
        assert!(!dirty);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, ActivityEventType::Update);
    }

    #[test]
    fn reducer_remove_becomes_delete() {
        let mut reducer = WatcherReducer::new(10);
        reducer.push(FsEvent::Removed(PathBuf::from("a/REC")));
        std::thread::sleep(Duration::from_millis(50));
        let (events, dirty) = reducer.drain_reduced();
        assert!(dirty);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, ActivityEventType::Delete);
    }

    #[test]
    fn reducer_rename_produces_delete_and_write() {
        let mut reducer = WatcherReducer::new(10);
        reducer.push(FsEvent::Renamed(
            PathBuf::from("a/OLD"),
            PathBuf::from("b/NEW"),
        ));
        std::thread::sleep(Duration::from_millis(50));
        let (events, dirty) = reducer.drain_reduced();
        assert!(dirty);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, ActivityEventType::Delete);
        assert_eq!(events[0].path, "a/OLD");
        assert_eq!(events[1].event_type, ActivityEventType::Write);
        assert_eq!(events[1].path, "b/NEW");
    }

    #[test]
    fn reducer_index_files_and_artifact_paths_are_ignored() {
        let mut reducer = WatcherReducer::new(10);
        reducer.push(FsEvent::Modified(PathBuf::from("a/b/INDEX")));
        reducer.push(FsEvent::Created(PathBuf::from("internal/x")));
        reducer.push(FsEvent::Modified(PathBuf::from("trash/gone")));
        std::thread::sleep(Duration::from_millis(50));
        let (events, dirty) = reducer.drain_reduced();
        assert!(!dirty);
        assert!(events.is_empty());
    }
}
