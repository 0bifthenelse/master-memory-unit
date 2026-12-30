use crate::activity::{ActivityEvent, ActivityEventType, OpIdGen};
use crate::persistent::MemoryStore;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Best-effort Unix datagram bus that delivers successful MCP operation paths
/// from the MCP server process to a running TUI process. The bus lives in
/// `$XDG_RUNTIME_DIR/master-memory/<root hash>.sock` with its lock beside it;
/// the runtime directory keeps the socket off network file systems, which
/// refuse socket creation, and avoids a lookup in the memory root on each
/// request. Without `XDG_RUNTIME_DIR` there is no bus: publishing does
/// nothing and binding fails.
///
/// Wire format: 4-byte magic `MMU1`, then either:
///   - kinds `1..=8` (single-shot / recently-accessed events, unchanged):
///     1-byte event kind + up to 4096 UTF-8 path bytes. The empty path
///     represents root activity.
///   - kind `0x15` (operation start): 1-byte event kind + 1-byte base kind
///     (one of `1..=8`) + 8-byte big-endian op id + up to 4096 UTF-8 path
///     bytes (may be empty).
///   - kind `0x16` (operation complete): 1-byte event kind + 8-byte
///     big-endian op id (no path).
///
/// A missing or full socket is best-effort telemetry loss and MUST NOT change
/// an MCP tool result.
const RUNTIME_SUBDIR: &str = "master-memory";
const SOCKET_SUFFIX: &str = ".sock";
const LOCK_SUFFIX: &str = ".lock";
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

fn root_hash(canonical_root: &Path) -> String {
    let digest = Sha256::digest(canonical_root.as_os_str().as_encoded_bytes());
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn runtime_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    if dir.is_empty() {
        return None;
    }
    Some(PathBuf::from(dir).join(RUNTIME_SUBDIR))
}

fn socket_path_for_root(canonical_root: &Path) -> Option<PathBuf> {
    Some(runtime_dir()?.join(format!("{}{SOCKET_SUFFIX}", root_hash(canonical_root))))
}

fn lock_path_for(sock: &Path) -> PathBuf {
    let mut lock = sock.as_os_str().to_os_string();
    lock.push(LOCK_SUFFIX);
    PathBuf::from(lock)
}

// ── Publisher ──────────────────────────────────────────────────────────────

/// Publishes activity events to the TUI subscriber over a Unix datagram socket.
/// Publishing is best-effort: a missing socket, full buffer, or I/O error
/// returns the error rather than panicking or blocking the caller.
#[derive(Debug, Clone)]
pub struct ActivityPublisher {
    sock: Option<PathBuf>,
}

impl ActivityPublisher {
    /// Creates a publisher for the standard runtime socket of this memory
    /// root. Without `XDG_RUNTIME_DIR` it does nothing. No socket is opened
    /// until the first `publish`.
    pub fn new(store: &MemoryStore) -> Self {
        ActivityPublisher {
            sock: socket_path_for_root(store.canonical_root()),
        }
    }

    /// Creates a publisher that sends to `sock`. Tests and callers that place
    /// the socket themselves use this.
    pub fn at(sock: impl AsRef<Path>) -> Self {
        ActivityPublisher {
            sock: Some(sock.as_ref().to_path_buf()),
        }
    }

    /// Publishes one event datagram. Returns `Ok(())` on successful send,
    /// or an I/O error if the socket is absent, full, or otherwise unreachable.
    /// The caller should always ignore the error unless debugging.
    pub fn publish(&self, event_type: ActivityEventType, path: &str) -> io::Result<()> {
        let Some(sock_path) = self.sock.as_deref() else {
            return Ok(());
        };
        if !sock_path.exists() {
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
        sock.send_to(&buf, sock_path)?;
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
        let Some(sock_path) = self.sock.as_deref() else {
            return Ok(());
        };
        if !sock_path.exists() {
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
        sock.send_to(&buf, sock_path)?;
        Ok(())
    }

    /// Publishes an operation-complete datagram (kind `0x16`). `path` is
    /// validated the same way as `publish`/`publish_start` for
    /// defense-in-depth, but is not part of the wire payload — only `op_id`
    /// is sent, since completion never needs a namespace.
    pub fn publish_complete(&self, op_id: u64, path: &str) -> io::Result<()> {
        let Some(sock_path) = self.sock.as_deref() else {
            return Ok(());
        };
        if !sock_path.exists() {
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
        sock.send_to(&buf, sock_path)?;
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
/// `bind` with a `MemoryStore` reference, or `bind_at` with an explicit
/// socket path. Only one subscriber may be active per memory root at a time;
/// a second bind attempt fails with `AlreadyExists` unless the lock-holding
/// PID is stale.
#[derive(Debug)]
pub struct ActivitySubscriber {
    sock: UnixDatagram,
    lock_path: PathBuf,
    sock_path: PathBuf,
    /// Incoming data buffer reused across `poll` calls.
    buf: Vec<u8>,
}

fn create_lock_file(lock_path: &Path) -> io::Result<()> {
    let lock_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(lock_path)?;
    writeln!(&lock_file, "{}", std::process::id())?;
    lock_file.sync_all()
}

impl ActivitySubscriber {
    /// Binds the activity subscriber socket for the standard runtime socket
    /// of this store. Returns `NotFound` when `XDG_RUNTIME_DIR` is not set.
    pub fn bind(store: &MemoryStore) -> io::Result<Self> {
        let sock = socket_path_for_root(store.canonical_root())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
        Self::bind_at(sock)
    }

    /// Binds the activity subscriber socket at `sock_path`, with its lock
    /// file beside it.
    ///
    /// Creates the parent directory with mode `0700`, acquires the lock
    /// atomically and writes the current PID, then binds the socket with
    /// mode `0600` and sets it to non-blocking.
    ///
    /// Returns `AlreadyExists` if another live TUI holds the lock; if the
    /// lock holder's PID is dead, removes stale artifacts and retries once.
    pub fn bind_at(sock_path: impl AsRef<Path>) -> io::Result<Self> {
        let sp = sock_path.as_ref().to_path_buf();
        let lp = lock_path_for(&sp);
        let dir = sp.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "activity socket has no directory",
            )
        })?;
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;

        match create_lock_file(&lp) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let stale = fs::read_to_string(&lp)
                    .ok()
                    .and_then(|pid| pid.trim().parse::<u32>().ok())
                    .is_none_or(|pid| !Path::new(&format!("/proc/{pid}")).exists());
                if !stale {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "another TUI is already running on this memory root",
                    ));
                }
                let _ = fs::remove_file(&sp);
                let _ = fs::remove_file(&lp);
                create_lock_file(&lp)?;
            }
            Err(error) => return Err(error),
        }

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
mod tests;
