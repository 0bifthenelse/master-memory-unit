use crate::activity::{ActivityEvent, ActivityEventType, OpIdGen};
use crate::persistent::MemoryStore;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Best-effort Unix datagram bus that delivers successful MCP operation paths
/// from the MCP server process to a running TUI process. The bus lives under
/// `<memory_root>/internal/activity/TUI.SOCK` and is protected by
/// `<memory_root>/internal/activity/TUI.LOCK` for single-TUI exclusivity.
///
/// Wire format: 4-byte magic `MMU1`, then either:
///   - kinds `1..=8` (single-shot / recently-accessed events, unchanged):
///     1-byte event kind + up to 4096 UTF-8 path bytes. The empty path
///     represents root (`/master/memory`) activity.
///   - kind `0x15` (operation start): 1-byte event kind + 1-byte base kind
///     (one of `1..=8`) + 8-byte big-endian op id + up to 4096 UTF-8 path
///     bytes (may be empty).
///   - kind `0x16` (operation complete): 1-byte event kind + 8-byte
///     big-endian op id (no path).
///
/// A missing or full socket is best-effort telemetry loss and MUST NOT change
/// an MCP tool result.
const ACTIVITY_DIR: &str = "internal/activity";
const SOCK_NAME: &str = "TUI.SOCK";
const LOCK_NAME: &str = "TUI.LOCK";
const MAGIC: &[u8; 4] = b"MMU1";
const MAX_PATH_BYTES: usize = 4096;
/// Header bytes preceding the path in the largest frame shape (Start:
/// magic + kind + base_kind + op_id).
const START_HEADER_BYTES: usize = 4 + 1 + 1 + 8;
const MAX_DATAGRAM_BYTES: usize = START_HEADER_BYTES + MAX_PATH_BYTES; // 4110
const EVENT_KIND_START: u8 = 0x15;
const EVENT_KIND_COMPLETE: u8 = 0x16;

fn kind_byte(event_type: ActivityEventType) -> Option<u8> {
    Some(match event_type {
        ActivityEventType::Read => 1,
        ActivityEventType::Write => 2,
        ActivityEventType::Search => 3,
        ActivityEventType::Recall => 4,
        ActivityEventType::CacheHit => 5,
        ActivityEventType::CacheMiss => 6,
        ActivityEventType::Update => 7,
        ActivityEventType::Delete => 8,
    })
}

fn from_kind_byte(b: u8) -> Option<ActivityEventType> {
    Some(match b {
        1 => ActivityEventType::Read,
        2 => ActivityEventType::Write,
        3 => ActivityEventType::Search,
        4 => ActivityEventType::Recall,
        5 => ActivityEventType::CacheHit,
        6 => ActivityEventType::CacheMiss,
        7 => ActivityEventType::Update,
        8 => ActivityEventType::Delete,
        _ => return None,
    })
}

/// Rejects paths that are absolute, contain control characters, empty
/// interior components, `.`, `..`, or whose first component is
/// `internal`, `trash`, or `unit`.  Returns `true` if the path is valid
/// for publishing.
fn validate_activity_path(path: &str) -> bool {
    if path.is_empty() {
        return true; // root activity is valid
    }
    // Reject control characters
    if path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    // Reject absolute
    if path.starts_with('/') {
        return false;
    }
    let mut components = path.split('/');
    let first = match components.next() {
        Some(c) => c,
        None => return false,
    };
    // Reject first component being reserved
    if first == "internal" || first == "trash" || first == "unit" {
        return false;
    }
    // Validate all components
    for comp in std::iter::once(first).chain(components) {
        if comp.is_empty() || comp == "." || comp == ".." {
            return false;
        }
    }
    true
}

fn activity_dir(store: &MemoryStore) -> PathBuf {
    store.root().join(ACTIVITY_DIR)
}

fn sock_path(store: &MemoryStore) -> PathBuf {
    activity_dir(store).join(SOCK_NAME)
}

fn lock_path(store: &MemoryStore) -> PathBuf {
    activity_dir(store).join(LOCK_NAME)
}

// ── Publisher ──────────────────────────────────────────────────────────────

/// Publishes activity events to the TUI subscriber over a Unix datagram socket.
/// Publishing is best-effort: a missing socket, full buffer, or I/O error
/// returns the error rather than panicking or blocking the caller.
#[derive(Debug, Clone)]
pub struct ActivityPublisher {
    sock: PathBuf,
}

impl ActivityPublisher {
    /// Creates a publisher that will send to the standard socket under
    /// the given store root. No socket is opened until the first `publish`.
    pub fn new(store: &MemoryStore) -> Self {
        ActivityPublisher {
            sock: sock_path(store),
        }
    }

    /// Publishes one event datagram. Returns `Ok(())` on successful send,
    /// or an I/O error if the socket is absent, full, or otherwise unreachable.
    /// The caller should always ignore the error unless debugging.
    pub fn publish(&self, event_type: ActivityEventType, path: &str) -> io::Result<()> {
        if !self.sock.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "TUI activity socket does not exist",
            ));
        }
        if !validate_activity_path(path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid activity path",
            ));
        }
        let kind = kind_byte(event_type)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown event type"))?;

        let path_bytes = path.as_bytes();
        if path_bytes.len() > MAX_PATH_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "path too long"));
        }

        let mut buf = Vec::with_capacity(6 + path_bytes.len());
        buf.extend_from_slice(MAGIC);
        buf.push(kind);
        buf.extend_from_slice(path_bytes);

        let sock = UnixDatagram::unbound()?;
        sock.send_to(&buf, &self.sock)?;
        Ok(())
    }

    /// Publishes an operation-start datagram (kind `0x15`). Same validation
    /// and best-effort semantics as `publish`: the caller should always
    /// ignore the error unless debugging.
    pub fn publish_start(
        &self,
        op_id: u64,
        event_type: ActivityEventType,
        path: &str,
    ) -> io::Result<()> {
        if !self.sock.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "TUI activity socket does not exist",
            ));
        }
        if !validate_activity_path(path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid activity path",
            ));
        }
        let kind = kind_byte(event_type)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown event type"))?;

        let path_bytes = path.as_bytes();
        if path_bytes.len() > MAX_PATH_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "path too long"));
        }

        let mut buf = Vec::with_capacity(START_HEADER_BYTES + path_bytes.len());
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_START);
        buf.push(kind);
        buf.extend_from_slice(&op_id.to_be_bytes());
        buf.extend_from_slice(path_bytes);

        let sock = UnixDatagram::unbound()?;
        sock.send_to(&buf, &self.sock)?;
        Ok(())
    }

    /// Publishes an operation-complete datagram (kind `0x16`). `path` is
    /// validated the same way as `publish`/`publish_start` for
    /// defense-in-depth, but is not part of the wire payload — only `op_id`
    /// is sent, since completion never needs a namespace.
    pub fn publish_complete(&self, op_id: u64, path: &str) -> io::Result<()> {
        if !self.sock.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "TUI activity socket does not exist",
            ));
        }
        if !validate_activity_path(path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid activity path",
            ));
        }

        let mut buf = Vec::with_capacity(4 + 1 + 8);
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_COMPLETE);
        buf.extend_from_slice(&op_id.to_be_bytes());

        let sock = UnixDatagram::unbound()?;
        sock.send_to(&buf, &self.sock)?;
        Ok(())
    }
}

// ── Wire event / lifecycle scope ──────────────────────────────────────────

/// Everything `ActivitySubscriber::poll` can decode off the wire: the
/// existing single-shot kinds `1..=8` (unchanged semantics, feeds the
/// "recently accessed" glow), plus the new operation-lifecycle kinds used
/// for per-root "currently active" lane tracking.
#[derive(Debug, Clone)]
pub enum ActivityWireEvent {
    /// Existing kinds `1..=8`, unchanged semantics.
    Single(ActivityEvent),
    Start {
        op_id: u64,
        event_type: ActivityEventType,
        path: String,
        namespace: String,
        timestamp: Instant,
    },
    Complete {
        op_id: u64,
        timestamp: Instant,
    },
}

/// RAII helper that publishes an operation-start event on construction and
/// guarantees a matching operation-complete event is published when it goes
/// out of scope — on every code path, including early `return`/`?`/unwind.
/// Both publishes are best-effort: a missing or full socket never affects
/// caller behavior.
pub struct ActivityScope<'a> {
    publisher: &'a ActivityPublisher,
    op_id: u64,
    path: String,
}

impl<'a> ActivityScope<'a> {
    /// Allocates a fresh op id from `gen`, best-effort publishes an
    /// operation-start event, and returns a scope guard whose `Drop` impl
    /// best-effort publishes the matching completion.
    pub fn begin(
        publisher: &'a ActivityPublisher,
        gen: &OpIdGen,
        event_type: ActivityEventType,
        path: &str,
    ) -> Self {
        let op_id = gen.next();
        let _ = publisher.publish_start(op_id, event_type, path);
        ActivityScope {
            publisher,
            op_id,
            path: path.to_string(),
        }
    }
}

impl<'a> Drop for ActivityScope<'a> {
    fn drop(&mut self) {
        let _ = self.publisher.publish_complete(self.op_id, &self.path);
    }
}

// ── Subscriber ─────────────────────────────────────────────────────────────

/// Receives activity events published by the MCP server. Created by calling
/// `bind` with a `MemoryStore` reference. Only one subscriber may be active
/// per memory root at a time; a second bind attempt fails with `AlreadyExists`
/// unless the lock-holding PID is stale.
#[derive(Debug)]
pub struct ActivitySubscriber {
    sock: UnixDatagram,
    lock_path: PathBuf,
    sock_path: PathBuf,
    /// Incoming data buffer reused across `poll` calls.
    buf: Vec<u8>,
}

impl ActivitySubscriber {
    /// Binds the activity subscriber socket for the given store root.
    ///
    /// Creates `internal/activity` with mode `0700`, acquires `TUI.LOCK`
    /// atomically and writes the current PID, then binds `TUI.SOCK` with
    /// mode `0600` and sets it to non-blocking.
    ///
    /// Returns `AlreadyExists` if another live TUI holds the lock; if the
    /// lock holder's PID is dead, removes stale artifacts and retries once.
    pub fn bind(store: &MemoryStore) -> io::Result<Self> {
        let dir = activity_dir(store);
        let lp = lock_path(store);
        let sp = sock_path(store);

        // Create directory
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;

        // Try to acquire the lock atomically
        let lock_result = OpenOptions::new().write(true).create_new(true).open(&lp);

        match lock_result {
            Ok(lock_file) => {
                // Write our PID
                let pid = std::process::id();
                writeln!(&lock_file, "{pid}")?;
                lock_file.sync_all()?;
                fs::set_permissions(&lp, fs::Permissions::from_mode(0o600))?;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                // Stale lock check
                if let Ok(pid_str) = fs::read_to_string(&lp) {
                    if let Ok(pid) = pid_str.trim().parse::<u32>() {
                        let proc_path = format!("/proc/{pid}");
                        if !Path::new(&proc_path).exists() {
                            // Stale PID; clean up and retry once
                            let _ = fs::remove_file(&sp);
                            let _ = fs::remove_file(&lp);
                            // Retry once
                            let lock_file =
                                OpenOptions::new().write(true).create_new(true).open(&lp)?;
                            let my_pid = std::process::id();
                            writeln!(&lock_file, "{my_pid}")?;
                            lock_file.sync_all()?;
                            fs::set_permissions(&lp, fs::Permissions::from_mode(0o600))?;
                        } else {
                            return Err(io::Error::new(
                                io::ErrorKind::AlreadyExists,
                                "another TUI is already running on this memory root",
                            ));
                        }
                    } else {
                        // Malformed lock; remove and retry once
                        let _ = fs::remove_file(&sp);
                        let _ = fs::remove_file(&lp);
                        return Self::bind(store);
                    }
                } else {
                    // Unreadable lock; remove and retry once
                    let _ = fs::remove_file(&sp);
                    let _ = fs::remove_file(&lp);
                    return Self::bind(store);
                }
            }
            Err(e) => return Err(e),
        }

        // Clean up stale socket if any, then bind
        let _ = fs::remove_file(&sp);
        let sock = UnixDatagram::bind(&sp)?;
        sock.set_nonblocking(true)?;
        fs::set_permissions(&sp, fs::Permissions::from_mode(0o600))?;

        Ok(ActivitySubscriber {
            sock,
            lock_path: lp,
            sock_path: sp,
            buf: Vec::with_capacity(MAX_DATAGRAM_BYTES),
        })
    }

    /// Returns at most `limit` received wire events (single-shot activity,
    /// operation starts, and operation completes). Invalid, malformed, or
    /// rejected datagrams are silently skipped. All returned events share a
    /// single `Instant::now()` receive timestamp.
    pub fn poll(&mut self, limit: usize) -> Vec<ActivityWireEvent> {
        if limit == 0 {
            return Vec::new();
        }
        let mut events = Vec::new();
        let recv_instant = Instant::now();

        for _ in 0..limit {
            self.buf.clear();
            self.buf.resize(MAX_DATAGRAM_BYTES, 0u8);

            match self.sock.recv(&mut self.buf) {
                Ok(n) => {
                    self.buf.truncate(n);
                    if let Some(ev) = Self::parse_datagram(&self.buf, recv_instant) {
                        events.push(ev);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => continue,
            }
        }

        events
    }

    /// Parses one datagram, dispatching on the kind byte to the shape it
    /// encodes. Returns `None` for anything malformed, truncated, or
    /// otherwise invalid; never panics on garbage input.
    fn parse_datagram(buf: &[u8], recv_instant: Instant) -> Option<ActivityWireEvent> {
        if buf.len() < 5 || buf[..4] != *MAGIC {
            return None;
        }
        match buf[4] {
            EVENT_KIND_START => Self::parse_start_datagram(buf, recv_instant),
            EVENT_KIND_COMPLETE => Self::parse_complete_datagram(buf, recv_instant),
            _ => Self::parse_single_datagram(buf, recv_instant).map(ActivityWireEvent::Single),
        }
    }

    /// Parses the existing single-shot shape (kinds `1..=8`):
    /// `MAGIC + kind + path`.
    fn parse_single_datagram(buf: &[u8], recv_instant: Instant) -> Option<ActivityEvent> {
        let kind = from_kind_byte(buf[4])?;
        let path_bytes = &buf[5..];
        let path_str = if path_bytes.is_empty() {
            ""
        } else {
            std::str::from_utf8(path_bytes).ok()?
        };
        if !validate_activity_path(path_str) {
            return None;
        }

        let path = path_str.to_string();
        let namespace = Path::new(path_str)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();

        Some(ActivityEvent {
            event_type: kind,
            path,
            namespace,
            timestamp: recv_instant,
        })
    }

    /// Parses an operation-start datagram (kind `0x15`):
    /// `MAGIC + 0x15 + base_kind + op_id(8 BE) + path`.
    fn parse_start_datagram(buf: &[u8], recv_instant: Instant) -> Option<ActivityWireEvent> {
        if buf.len() < START_HEADER_BYTES {
            return None;
        }
        let event_type = from_kind_byte(buf[5])?;
        let op_id = u64::from_be_bytes(buf[6..14].try_into().ok()?);
        let path_bytes = &buf[14..];
        let path_str = if path_bytes.is_empty() {
            ""
        } else {
            std::str::from_utf8(path_bytes).ok()?
        };
        if !validate_activity_path(path_str) {
            return None;
        }
        let path = path_str.to_string();
        let namespace = Path::new(path_str)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();

        Some(ActivityWireEvent::Start {
            op_id,
            event_type,
            path,
            namespace,
            timestamp: recv_instant,
        })
    }

    /// Parses an operation-complete datagram (kind `0x16`):
    /// `MAGIC + 0x16 + op_id(8 BE)`. No path on the wire.
    fn parse_complete_datagram(buf: &[u8], recv_instant: Instant) -> Option<ActivityWireEvent> {
        if buf.len() != 4 + 1 + 8 {
            return None;
        }
        let op_id = u64::from_be_bytes(buf[5..13].try_into().ok()?);
        Some(ActivityWireEvent::Complete {
            op_id,
            timestamp: recv_instant,
        })
    }
}

impl Drop for ActivitySubscriber {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.sock_path);
        let _ = fs::remove_file(&self.lock_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistent::MemoryStore;
    use std::fs;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_actbus_test_{}_{}",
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
    fn validate_path_accepts_root() {
        assert!(validate_activity_path(""));
    }

    #[test]
    fn validate_path_accepts_normal() {
        assert!(validate_activity_path("samples/tui/ORIENTATION"));
    }

    #[test]
    fn validate_path_rejects_absolute() {
        assert!(!validate_activity_path("/master/memory/x"));
    }

    #[test]
    fn validate_path_rejects_reserved_prefix() {
        assert!(!validate_activity_path("trash/a"));
        assert!(!validate_activity_path("unit/CORE"));
        assert!(!validate_activity_path("internal/search/INDEX"));
    }

    #[test]
    fn validate_path_rejects_dot_and_dotdot() {
        assert!(!validate_activity_path("a/./b"));
        assert!(!validate_activity_path("a/../b"));
    }

    #[test]
    fn validate_path_rejects_empty_components() {
        assert!(!validate_activity_path("a//b"));
    }

    #[test]
    fn validate_path_rejects_control_chars() {
        assert!(!validate_activity_path("a\nb"));
        assert!(!validate_activity_path("a\tb"));
    }

    #[test]
    fn kind_byte_round_trips_all_types() {
        for t in &[
            ActivityEventType::Read,
            ActivityEventType::Write,
            ActivityEventType::Search,
            ActivityEventType::Recall,
            ActivityEventType::CacheHit,
            ActivityEventType::CacheMiss,
            ActivityEventType::Update,
            ActivityEventType::Delete,
        ] {
            let b = kind_byte(*t).unwrap();
            let back = from_kind_byte(b).unwrap();
            assert_eq!(*t, back);
        }
    }

    #[test]
    fn publisher_subscriber_same_process_round_trip() {
        let (store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind(&store).unwrap();
        let publisher = ActivityPublisher::new(&store);

        publisher
            .publish(ActivityEventType::Read, "samples/tui/ORIENTATION")
            .unwrap();

        let events = subscriber.poll(64);
        assert_eq!(events.len(), 1);
        match &events[0] {
            ActivityWireEvent::Single(ev) => {
                assert_eq!(ev.event_type, ActivityEventType::Read);
                assert_eq!(ev.path, "samples/tui/ORIENTATION");
                assert_eq!(ev.namespace, "samples/tui");
            }
            other => panic!("expected Single event, got {other:?}"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn subscriber_poll_returns_at_most_limit_events() {
        let (store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind(&store).unwrap();
        let publisher = ActivityPublisher::new(&store);

        for i in 0..10 {
            publisher
                .publish(ActivityEventType::Read, &format!("a/{i}"))
                .unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));

        let events = subscriber.poll(5);
        assert_eq!(events.len(), 5);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejected_paths_do_not_appear_in_poll() {
        let (store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind(&store).unwrap();
        let publisher = ActivityPublisher::new(&store);

        // This should fail at publish side
        assert!(publisher
            .publish(ActivityEventType::Read, "unit/CORE")
            .is_err());
        // This should succeed at publish but be rejected by subscriber
        // We can test subscriber-side rejection by writing a malformed
        // datagram directly. For the normal path, just verify invalid
        // paths are rejected at publish.

        let events = subscriber.poll(64);
        assert!(events.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_subscriber_does_not_block_publisher() {
        let (store, dir) = temp_store();
        let publisher = ActivityPublisher::new(&store);

        // No subscriber; publish returns NotFound
        let result = publisher.publish(ActivityEventType::Read, "some/path");
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn second_bind_fails_with_already_exists() {
        let (store, dir) = temp_store();
        let _s1 = ActivitySubscriber::bind(&store).unwrap();

        let result = ActivitySubscriber::bind(&store);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn drop_cleans_up_socket_and_lock() {
        let (store, dir) = temp_store();
        {
            let _subscriber = ActivitySubscriber::bind(&store).unwrap();
            let lp = lock_path(&store);
            let sp = sock_path(&store);
            assert!(lp.exists());
            assert!(sp.exists());
        }
        // After drop, socket and lock should be gone
        let lp = lock_path(&store);
        let sp = sock_path(&store);
        assert!(!lp.exists());
        assert!(!sp.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stale_lock_removed_when_pid_dead() {
        let (store, dir) = temp_store();
        // Write a stale lock with a non-existent PID
        let lock_dir = activity_dir(&store);
        fs::create_dir_all(&lock_dir).unwrap();
        let lp = lock_path(&store);
        fs::write(&lp, b"999999999\n").unwrap();

        // Bind should succeed (the stale PID won't be in /proc)
        let _subscriber = ActivitySubscriber::bind(&store).unwrap();
        // Lock should exist now with our real PID
        assert!(lp.exists());
        let content = fs::read_to_string(&lp).unwrap();
        assert_eq!(content.trim(), format!("{}", std::process::id()));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_path_is_valid_root_pulse() {
        let (store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind(&store).unwrap();
        let publisher = ActivityPublisher::new(&store);

        publisher.publish(ActivityEventType::Read, "").unwrap();

        let events = subscriber.poll(64);
        assert_eq!(events.len(), 1);
        match &events[0] {
            ActivityWireEvent::Single(ev) => {
                assert_eq!(ev.path, "");
                assert_eq!(ev.namespace, "");
            }
            other => panic!("expected Single event, got {other:?}"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    fn temp_store() -> (MemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_actbus_wire_test_{}_{}",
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
    fn start_and_complete_datagrams_round_trip_through_parse_datagram() {
        let now = Instant::now();

        let mut start_buf = Vec::new();
        start_buf.extend_from_slice(MAGIC);
        start_buf.push(EVENT_KIND_START);
        start_buf.push(kind_byte(ActivityEventType::Write).unwrap());
        start_buf.extend_from_slice(&42u64.to_be_bytes());
        start_buf.extend_from_slice(b"cortex/RULE");

        match ActivitySubscriber::parse_datagram(&start_buf, now) {
            Some(ActivityWireEvent::Start {
                op_id,
                event_type,
                path,
                namespace,
                ..
            }) => {
                assert_eq!(op_id, 42);
                assert_eq!(event_type, ActivityEventType::Write);
                assert_eq!(path, "cortex/RULE");
                assert_eq!(namespace, "cortex");
            }
            other => panic!("expected Start event, got {other:?}"),
        }

        let mut complete_buf = Vec::new();
        complete_buf.extend_from_slice(MAGIC);
        complete_buf.push(EVENT_KIND_COMPLETE);
        complete_buf.extend_from_slice(&42u64.to_be_bytes());

        match ActivitySubscriber::parse_datagram(&complete_buf, now) {
            Some(ActivityWireEvent::Complete { op_id, .. }) => assert_eq!(op_id, 42),
            other => panic!("expected Complete event, got {other:?}"),
        }
    }

    #[test]
    fn start_with_empty_path_round_trips_as_root_activity() {
        let now = Instant::now();
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_START);
        buf.push(kind_byte(ActivityEventType::Read).unwrap());
        buf.extend_from_slice(&7u64.to_be_bytes());
        // no path bytes appended: empty path

        match ActivitySubscriber::parse_datagram(&buf, now) {
            Some(ActivityWireEvent::Start { op_id, path, .. }) => {
                assert_eq!(op_id, 7);
                assert_eq!(path, "");
            }
            other => panic!("expected Start event, got {other:?}"),
        }
    }

    #[test]
    fn truncated_start_datagram_does_not_panic_and_is_skipped() {
        let now = Instant::now();
        // Too short to contain a full header (magic + kind + base_kind + op_id).
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_START);
        buf.push(kind_byte(ActivityEventType::Read).unwrap());
        buf.extend_from_slice(&[0u8, 1, 2]); // only 3 of 8 op_id bytes

        assert!(ActivitySubscriber::parse_datagram(&buf, now).is_none());
    }

    #[test]
    fn truncated_complete_datagram_does_not_panic_and_is_skipped() {
        let now = Instant::now();
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        buf.push(EVENT_KIND_COMPLETE);
        buf.extend_from_slice(&[0u8, 1, 2]); // only 3 of 8 op_id bytes

        assert!(ActivitySubscriber::parse_datagram(&buf, now).is_none());
    }

    #[test]
    fn garbage_buffer_for_new_kinds_never_panics() {
        let now = Instant::now();
        for buf in [
            Vec::new(),
            vec![0xff; 3],
            {
                let mut b = MAGIC.to_vec();
                b.push(EVENT_KIND_START);
                b
            },
            {
                let mut b = MAGIC.to_vec();
                b.push(EVENT_KIND_COMPLETE);
                b
            },
        ] {
            assert!(ActivitySubscriber::parse_datagram(&buf, now).is_none());
        }
    }

    #[test]
    fn start_and_complete_publish_round_trip_end_to_end() {
        let (store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind(&store).unwrap();
        let publisher = ActivityPublisher::new(&store);

        publisher
            .publish_start(1, ActivityEventType::Write, "cortex/RULE")
            .unwrap();
        publisher.publish_complete(1, "cortex/RULE").unwrap();

        let events = subscriber.poll(64);
        assert_eq!(events.len(), 2);
        match &events[0] {
            ActivityWireEvent::Start { op_id, path, .. } => {
                assert_eq!(*op_id, 1);
                assert_eq!(path, "cortex/RULE");
            }
            other => panic!("expected Start event, got {other:?}"),
        }
        match &events[1] {
            ActivityWireEvent::Complete { op_id, .. } => assert_eq!(*op_id, 1),
            other => panic!("expected Complete event, got {other:?}"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn activity_scope_publishes_start_then_complete_on_drop() {
        let (store, dir) = temp_store();
        let mut subscriber = ActivitySubscriber::bind(&store).unwrap();
        let publisher = ActivityPublisher::new(&store);
        let gen = OpIdGen::new();

        {
            let _scope =
                ActivityScope::begin(&publisher, &gen, ActivityEventType::Read, "cortex/RULE");
            let events = subscriber.poll(64);
            assert_eq!(events.len(), 1);
            assert!(matches!(events[0], ActivityWireEvent::Start { .. }));
        }
        // Drop published the completion.
        let events = subscriber.poll(64);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], ActivityWireEvent::Complete { .. }));

        std::fs::remove_dir_all(&dir).ok();
    }
}
