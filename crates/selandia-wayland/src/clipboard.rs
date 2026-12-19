//! Native Wayland clipboard daemon & publisher engine (`ext-data-control-v1` with automatic
//! fallback to `zwlr-data-control-v1`), completely replacing `wl-paste --watch`, `cliphist`,
//! `wl-copy`, and `wl-clip-persist`.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self as std_mpsc, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::sync::mpsc;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child};

use crate::official::ext_data_control_v1::{
    ext_data_control_device_v1::{self, EVT_DATA_OFFER_OPCODE as EXT_DATA_OFFER_OPCODE, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use crate::wlr::zwlr_data_control_v1::{
    zwlr_data_control_device_v1::{self, EVT_DATA_OFFER_OPCODE as ZWLR_DATA_OFFER_OPCODE, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

/// Hard 16 MiB cap on incoming clipboard selection transfers so rogue clients never exhaust RAM.
pub const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;

/// Maximum wall-clock time spent draining a single selection offer pipe.
const PIPE_READ_TIMEOUT: Duration = Duration::from_millis(2500);

/// Maximum wall-clock time spent writing a selection payload to a pasting client.
const PIPE_WRITE_TIMEOUT: Duration = Duration::from_millis(2500);

/// Maximum concurrent pipe-writer threads serving paste requests.
const MAX_CONCURRENT_PIPE_SENDERS: usize = 8;
static ACTIVE_PIPE_SENDERS: AtomicUsize = AtomicUsize::new(0);

/// Caps on incoming `DataOffer` MIME metadata and in-flight pipe reads so rogue Wayland clients
/// cannot exhaust heap memory or file descriptors (`EMFILE`).
const MAX_TRACKED_OFFERS: usize = 64;
const MAX_MIMES_PER_OFFER: usize = 128;
const MAX_MIME_TYPE_BYTES: usize = 256;
const MAX_PENDING_RECEIVES: usize = 32;
const MAX_PENDING_ECHO_TOKENS: usize = 16;

/// Monotonic nonce generator for private self-echo sentinel MIME types (`x-selandia-self-*`).
static ECHO_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_echo_token() -> String {
    format!(
        "x-selandia-self-{}-{}",
        std::process::id(),
        ECHO_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

#[allow(clippy::mutable_key_type)] // Wayland `ObjectId` hashes by immutable wire ID; only liveness flag is atomic.
fn record_offer_mime(
    offer_mimes: &mut HashMap<ObjectId, Vec<String>>,
    offer_id: ObjectId,
    mime_type: String,
) {
    if mime_type.len() > MAX_MIME_TYPE_BYTES {
        return;
    }
    if !offer_mimes.contains_key(&offer_id) && offer_mimes.len() >= MAX_TRACKED_OFFERS {
        return;
    }
    let list = offer_mimes.entry(offer_id).or_default();
    if list.len() < MAX_MIMES_PER_OFFER {
        list.push(mime_type);
    }
}

/// KDE / KeePassXC / Bitwarden / 1Password secret selection marker MIME type.
pub const PASSWORD_MANAGER_HINT_MIME: &str = "x-kde-passwordManagerHint";

/// macOS / cross-platform concealed clipboard marker occasionally mirrored onto Wayland.
pub const CONCEALED_HINT_MIME: &str = "x-nspasteboard-concealed-type";

/// Ordered priority list for UTF-8 text clipboard selections.
pub const TEXT_MIME_PRIORITY: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// Ordered priority list for raster image clipboard selections.
pub const IMAGE_MIME_PRIORITY: &[&str] = &["image/png", "image/webp", "image/jpeg"];

/// Active Wayland data-control protocol negotiated with the compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataControlProtocol {
    /// Staging `ext_data_control_manager_v1` (preferred on Niri >= 26.04).
    ExtV1,
    /// Fallback `zwlr_data_control_manager_v1` (wlroots / legacy compositors).
    ZwlrV1,
}

/// High-level semantic classification of a clipboard selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardContentKind {
    Text,
    Image,
}

/// Event emitted by the native Wayland clipboard engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardEvent {
    /// New non-secret text or image selection captured within `MAX_CLIPBOARD_BYTES`.
    SelectionCaptured {
        kind: ClipboardContentKind,
        mime_type: String,
        bytes: Vec<u8>,
    },
    /// Selection advertised `x-kde-passwordManagerHint` (`secret`) and was intentionally ignored.
    SecretIgnored,
    /// Selection exceeded `MAX_CLIPBOARD_BYTES` (`16 MiB`) and was safely aborted.
    OversizeRejected {
        mime_type: String,
        limit_bytes: usize,
    },
    /// Selection was cleared on the seat (`selection(None)`).
    Cleared,
}

#[derive(Debug, Error)]
pub enum ClipboardError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland wire backend error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor exposes neither ext_data_control_manager_v1 nor zwlr_data_control_manager_v1")]
    UnsupportedCompositor,

    #[error("compositor exposes no wl_seat for clipboard observation")]
    MissingSeat,

    #[error("clipboard payload ({size} bytes) exceeds 16 MiB limit ({limit} bytes)")]
    PayloadTooLarge { size: usize, limit: usize },

    #[error("clipboard I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("clipboard daemon worker channel closed")]
    ChannelClosed,
}

/// Determine whether an advertised MIME list belongs to a password manager secret entry.
///
/// Any offer advertising `x-kde-passwordManagerHint` (unless an explicit non-`"secret"` hint
/// payload was inspected) or `x-nspasteboard-concealed-type` is treated as confidential so
/// passwords/OTPs never touch disk or logs.
pub fn is_secret_selection(mime_types: &[String], hint_payload: Option<&[u8]>) -> bool {
    let has_concealed = mime_types
        .iter()
        .any(|m| m.eq_ignore_ascii_case(CONCEALED_HINT_MIME));
    if has_concealed {
        return true;
    }

    let has_kde_hint = mime_types
        .iter()
        .any(|m| m.eq_ignore_ascii_case(PASSWORD_MANAGER_HINT_MIME));
    if !has_kde_hint {
        return false;
    }

    match hint_payload {
        None => true,
        Some(bytes) => {
            let trimmed = std::str::from_utf8(bytes)
                .unwrap_or("secret")
                .trim()
                .to_ascii_lowercase();
            trimmed.is_empty() || trimmed == "secret" || trimmed == "1" || trimmed == "true"
        }
    }
}

fn normalize_mime_for_match(mime: &str) -> String {
    let trimmed = mime.trim();
    if let Some((media, params)) = trimmed.split_once(';') {
        let mut out = media.trim().to_ascii_lowercase();
        for param in params.split(';') {
            let p = param.trim();
            if !p.is_empty() {
                out.push(';');
                out.push_str(&p.to_ascii_lowercase());
            }
        }
        out
    } else if trimmed.eq_ignore_ascii_case("text/plain") {
        "text/plain".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Select the highest-fidelity MIME type supported by Selandia Nyx from an offer's MIME list.
///
/// Prefers lossless/modern image formats when an image is copied alongside fallback text paths,
/// unless only text MIME types are present.
pub fn select_preferred_mime(mime_types: &[String]) -> Option<(ClipboardContentKind, String)> {
    for &img_mime in IMAGE_MIME_PRIORITY {
        if let Some(found) = mime_types.iter().find(|m| m.eq_ignore_ascii_case(img_mime)) {
            return Some((ClipboardContentKind::Image, found.clone()));
        }
    }
    for &txt_mime in TEXT_MIME_PRIORITY {
        if let Some(found) = mime_types
            .iter()
            .find(|m| normalize_mime_for_match(m) == txt_mime)
        {
            return Some((ClipboardContentKind::Text, found.clone()));
        }
    }
    None
}

/// Build the full list of MIME aliases to advertise when publishing `primary_mime`.
pub fn expand_published_mimes(primary_mime: &str) -> Vec<String> {
    let trimmed = primary_mime.trim();
    let norm = normalize_mime_for_match(trimmed);
    if norm.starts_with("text/plain") || trimmed == "UTF8_STRING" || trimmed == "STRING" || trimmed == "TEXT" {
        vec![
            "text/plain;charset=utf-8".to_string(),
            "UTF8_STRING".to_string(),
            "text/plain".to_string(),
            "STRING".to_string(),
            "TEXT".to_string(),
        ]
    } else if trimmed.is_empty() {
        vec!["text/plain;charset=utf-8".to_string(), "UTF8_STRING".to_string()]
    } else {
        vec![trimmed.to_string()]
    }
}

/// Create a non-blocking `O_CLOEXEC | O_NONBLOCK` POSIX pipe pair `(read_fd, write_fd)`.
pub fn create_nonblocking_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: `fds` points to 2 writable `c_int`s; `O_CLOEXEC | O_NONBLOCK` prevents FD leaks and blocking.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` succeeded and initialized two fresh open file descriptors owned by us.
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

#[derive(Debug, PartialEq, Eq)]
pub enum BoundedReadOutcome {
    Complete(Vec<u8>),
    Oversize,
}

/// Read all bytes from a non-blocking pipe up to `max_bytes` within `timeout`.
pub fn read_nonblocking_pipe_bounded(
    read_fd: OwnedFd,
    max_bytes: usize,
    timeout: Duration,
) -> io::Result<BoundedReadOutcome> {
    let deadline = Instant::now() + timeout;
    let mut out = Vec::with_capacity(4096);
    let mut scratch = [0_u8; 32 * 1024];

    loop {
        // SAFETY: `read_fd` is a valid open file descriptor and `scratch` is valid writable stack memory.
        let n = unsafe {
            libc::read(
                read_fd.as_raw_fd(),
                scratch.as_mut_ptr().cast::<libc::c_void>(),
                scratch.len(),
            )
        };
        if n > 0 {
            let chunk_len = n as usize;
            if out.len().saturating_add(chunk_len) > max_bytes {
                return Ok(BoundedReadOutcome::Oversize);
            }
            out.extend_from_slice(&scratch[..chunk_len]);
            continue;
        }
        if n == 0 {
            return Ok(BoundedReadOutcome::Complete(out));
        }

        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if err.kind() != io::ErrorKind::WouldBlock {
            return Err(err);
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out draining Wayland clipboard pipe",
            ));
        }
        let remain_ms = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(1, i32::MAX as u128) as i32;

        let mut pfd = libc::pollfd {
            fd: read_fd.as_raw_fd(),
            events: libc::POLLIN | libc::POLLHUP,
            revents: 0,
        };
        // SAFETY: `pfd` is a single valid stack `pollfd`.
        let prc = unsafe { libc::poll(&raw mut pfd, 1, remain_ms) };
        if prc < 0 {
            let perr = io::Error::last_os_error();
            if perr.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(perr);
        }
        if prc == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out polling Wayland clipboard pipe",
            ));
        }
    }
}

/// Write `payload` into recipient `fd` in non-blocking mode with timeout, ignoring broken pipes (`EPIPE`).
fn write_nonblocking_pipe_all(fd: OwnedFd, payload: &[u8], timeout: Duration) -> io::Result<()> {
    let raw = fd.as_raw_fd();
    // Ensure O_NONBLOCK is set on compositor-supplied send FD so a stalled client cannot block us.
    // SAFETY: `raw` is a valid open file descriptor owned by `fd`.
    unsafe {
        let flags = libc::fcntl(raw, libc::F_GETFL);
        if flags >= 0 {
            let _ = libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }

    let deadline = Instant::now() + timeout;
    let mut written = 0_usize;

    while written < payload.len() {
        let slice = &payload[written..];
        // SAFETY: `raw` is valid and `slice` points to initialized memory.
        let n = unsafe { libc::write(raw, slice.as_ptr().cast::<libc::c_void>(), slice.len()) };
        if n > 0 {
            written += n as usize;
            continue;
        }
        if n == 0 {
            break;
        }

        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::BrokenPipe => return Ok(()),
            io::ErrorKind::WouldBlock => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out writing clipboard selection to client",
                    ));
                }
                let remain_ms = deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, i32::MAX as u128) as i32;
                let mut pfd = libc::pollfd {
                    fd: raw,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: `pfd` is a valid stack `pollfd`.
                let prc = unsafe { libc::poll(&raw mut pfd, 1, remain_ms) };
                if prc < 0 {
                    let perr = io::Error::last_os_error();
                    if perr.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(perr);
                }
                if prc == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out waiting for clipboard receiver POLLOUT",
                    ));
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0
                    || ((pfd.revents & libc::POLLHUP) != 0 && (pfd.revents & libc::POLLOUT) == 0)
                {
                    return Ok(());
                }
            }
            _ => return Err(err),
        }
    }

    Ok(())
}

#[derive(Clone)]
struct PublishedSelection {
    mimes: Vec<String>,
    bytes: std::sync::Arc<[u8]>,
}

enum ActiveDevice {
    Ext(ExtDataControlDeviceV1),
    Zwlr(ZwlrDataControlDeviceV1),
}

enum ActiveSource {
    Ext(ExtDataControlSourceV1),
    Zwlr(ZwlrDataControlSourceV1),
}

struct PendingReceive {
    kind: ClipboardContentKind,
    mime_type: String,
    read_fd: OwnedFd,
    buf: Vec<u8>,
    deadline: Instant,
}

fn push_pending_receive(
    state: &mut ClipboardWaylandState,
    kind: ClipboardContentKind,
    mime_type: String,
    read_fd: OwnedFd,
) {
    let now = Instant::now();
    // Prune already-expired receive pipes first, then evict oldest if still at cap so FD count
    // stays strictly bounded under rapid clipboard churn.
    state.pending_receives.retain(|item| item.deadline > now);
    while state.pending_receives.len() >= MAX_PENDING_RECEIVES {
        tracing::debug!(
            cap = MAX_PENDING_RECEIVES,
            "evicting oldest pending clipboard receive at cap"
        );
        state.pending_receives.remove(0);
    }
    state.pending_receives.push(PendingReceive {
        kind,
        mime_type,
        read_fd,
        buf: Vec::with_capacity(4096),
        deadline: now + PIPE_READ_TIMEOUT,
    });
}

/// Match an incoming offer against our pending self-echo sentinel tokens.
///
/// Using an exact per-publish sentinel MIME (`x-selandia-self-<pid>-<seq>`) prevents a race where
/// another application copies plain text (`text/plain`) right after `set_clipboard` and gets
/// swallowed by a loose overlapping-MIME match.
fn consume_own_echo_token(
    offer_mimes: &[String],
    pending_tokens: &mut VecDeque<String>,
) -> bool {
    if pending_tokens.is_empty() {
        return false;
    }
    if let Some(pos) = pending_tokens
        .iter()
        .position(|tok| offer_mimes.iter().any(|m| m == tok))
    {
        pending_tokens.remove(pos);
        return true;
    }
    false
}

#[allow(clippy::mutable_key_type)] // Wayland `ObjectId` hashes by immutable wire ID.
fn register_data_offer(offer_mimes: &mut HashMap<ObjectId, Vec<String>>, offer_id: ObjectId) {
    if !offer_mimes.contains_key(&offer_id) && offer_mimes.len() >= MAX_TRACKED_OFFERS {
        tracing::debug!(
            cap = MAX_TRACKED_OFFERS,
            "ignoring excess Wayland data offer metadata at cap"
        );
        return;
    }
    offer_mimes.entry(offer_id).or_default();
}

fn handle_device_finished(state: &mut ClipboardWaylandState) {
    tracing::warn!("Wayland data-control device finished; terminating clipboard watcher");
    state.active_device = None;
    state.active_source = None;
    state.offer_mimes.clear();
    state.pending_own_echo_tokens.clear();
    state.device_finished = true;
}

fn should_skip_selection_common(
    state: &mut ClipboardWaylandState,
    mimes: &[String],
) -> bool {
    if state.suppress_self_selection_reads
        && consume_own_echo_token(mimes, &mut state.pending_own_echo_tokens)
    {
        return true;
    }
    // If our active source was already cancelled/replaced, drop any stale tokens so future offers
    // cannot match outdated state.
    if state.active_source.is_none() {
        state.pending_own_echo_tokens.clear();
    }
    false
}

struct ClipboardWaylandState {
    seat: Option<wl_seat::WlSeat>,
    ext_manager: Option<ExtDataControlManagerV1>,
    zwlr_manager: Option<ZwlrDataControlManagerV1>,
    active_device: Option<ActiveDevice>,
    active_source: Option<(ActiveSource, PublishedSelection)>,
    offer_mimes: HashMap<ObjectId, Vec<String>>,
    current_ext_offer: Option<ExtDataControlOfferV1>,
    current_zwlr_offer: Option<ZwlrDataControlOfferV1>,
    pending_receives: Vec<PendingReceive>,
    events: Vec<ClipboardEvent>,
    suppress_self_selection_reads: bool,
    pending_own_echo_tokens: VecDeque<String>,
    device_finished: bool,
}

impl ClipboardWaylandState {
    fn new() -> Self {
        Self {
            seat: None,
            ext_manager: None,
            zwlr_manager: None,
            active_device: None,
            active_source: None,
            offer_mimes: HashMap::new(),
            current_ext_offer: None,
            current_zwlr_offer: None,
            pending_receives: Vec::new(),
            events: Vec::new(),
            suppress_self_selection_reads: true,
            pending_own_echo_tokens: VecDeque::new(),
            device_finished: false,
        }
    }
}

/// Synchronous/event-driven native Wayland clipboard engine (`ext-data-control-v1` -> `zwlr-data-control-v1`).
pub struct ClipboardEngine {
    conn: Connection,
    event_queue: EventQueue<ClipboardWaylandState>,
    qh: QueueHandle<ClipboardWaylandState>,
    state: ClipboardWaylandState,
    protocol: DataControlProtocol,
}

impl ClipboardEngine {
    /// Connect to the live Wayland session, prefer `ext_data_control_manager_v1` (v1),
    /// and fall back automatically to `zwlr_data_control_manager_v1` (v2/v1).
    pub fn connect() -> Result<Self, ClipboardError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn)
    }

    /// Initialize the clipboard engine over an existing Wayland `Connection`.
    pub fn from_connection(conn: Connection) -> Result<Self, ClipboardError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = ClipboardWaylandState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        let seat = state.seat.clone().ok_or(ClipboardError::MissingSeat)?;

        let protocol = if let Some(ext_mgr) = state.ext_manager.as_ref() {
            let dev = ext_mgr.get_data_device(&seat, &qh, ());
            state.active_device = Some(ActiveDevice::Ext(dev));
            DataControlProtocol::ExtV1
        } else if let Some(zwlr_mgr) = state.zwlr_manager.as_ref() {
            let dev = zwlr_mgr.get_data_device(&seat, &qh, ());
            state.active_device = Some(ActiveDevice::Zwlr(dev));
            DataControlProtocol::ZwlrV1
        } else {
            return Err(ClipboardError::UnsupportedCompositor);
        };

        // Initial roundtrip receives existing clipboard offer & selection immediately.
        event_queue.roundtrip(&mut state)?;

        let mut engine = Self {
            conn,
            event_queue,
            qh,
            state,
            protocol,
        };
        engine.drain_pending_pipes();
        Ok(engine)
    }

    /// Return which Wayland data-control protocol was negotiated with the compositor.
    pub const fn active_protocol(&self) -> DataControlProtocol {
        self.protocol
    }

    /// Borrow the underlying Wayland connection FD for `poll`/`epoll` integration.
    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.conn.as_fd()
    }

    /// Publish `bytes` under `mime` (automatically advertising standard UTF-8 text MIME aliases
    /// when `mime` is textual) and keep the Wayland selection alive until replaced.
    pub fn set_clipboard(&mut self, mime: &str, bytes: Vec<u8>) -> Result<(), ClipboardError> {
        if bytes.len() > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::PayloadTooLarge {
                size: bytes.len(),
                limit: MAX_CLIPBOARD_BYTES,
            });
        }

        // Destroy any previously owned source cleanly before publishing the replacement.
        if let Some((old_src, _)) = self.state.active_source.take() {
            match old_src {
                ActiveSource::Ext(s) => s.destroy(),
                ActiveSource::Zwlr(s) => s.destroy(),
            }
        }

        let mimes = expand_published_mimes(mime);
        let published = PublishedSelection {
            mimes: mimes.clone(),
            bytes: std::sync::Arc::from(bytes),
        };
        let echo_token = next_echo_token();
        while self.state.pending_own_echo_tokens.len() >= MAX_PENDING_ECHO_TOKENS {
            self.state.pending_own_echo_tokens.pop_front();
        }
        self.state.pending_own_echo_tokens.push_back(echo_token.clone());

        match (&self.state.active_device, &self.state.ext_manager, &self.state.zwlr_manager) {
            (Some(ActiveDevice::Ext(dev)), Some(mgr), _) => {
                let src = mgr.create_data_source(&self.qh, ());
                for m in &mimes {
                    src.offer(m.clone());
                }
                src.offer(echo_token);
                dev.set_selection(Some(&src));
                self.state.active_source = Some((ActiveSource::Ext(src), published));
            }
            (Some(ActiveDevice::Zwlr(dev)), _, Some(mgr)) => {
                let src = mgr.create_data_source(&self.qh, ());
                for m in &mimes {
                    src.offer(m.clone());
                }
                src.offer(echo_token);
                dev.set_selection(Some(&src));
                self.state.active_source = Some((ActiveSource::Zwlr(src), published));
            }
            _ => return Err(ClipboardError::UnsupportedCompositor),
        }

        self.conn.flush()?;
        Ok(())
    }

    /// Clear the active seat clipboard selection (`set_selection(None)`).
    pub fn clear_clipboard(&mut self) -> Result<(), ClipboardError> {
        self.state.pending_own_echo_tokens.clear();
        if let Some((old_src, _)) = self.state.active_source.take() {
            match old_src {
                ActiveSource::Ext(s) => s.destroy(),
                ActiveSource::Zwlr(s) => s.destroy(),
            }
        }
        match &self.state.active_device {
            Some(ActiveDevice::Ext(dev)) => dev.set_selection(None),
            Some(ActiveDevice::Zwlr(dev)) => dev.set_selection(None),
            None => return Err(ClipboardError::UnsupportedCompositor),
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Non-blocking poll + dispatch step, returning all newly captured `ClipboardEvent`s.
    pub fn dispatch_timeout(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Vec<ClipboardEvent>, ClipboardError> {
        if self.state.device_finished {
            return Err(ClipboardError::ChannelClosed);
        }
        self.conn.flush()?;

        if let Some(guard) = self.event_queue.prepare_read() {
            let timeout_ms = match timeout {
                None => -1,
                Some(d) => d.as_millis().min(i32::MAX as u128) as i32,
            };
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid stack `pollfd` referencing the live Wayland socket FD.
            let rc = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
            if rc > 0 && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(err))
                        if err.kind() == io::ErrorKind::WouldBlock => {}
                    Err(err) => return Err(ClipboardError::Backend(err)),
                }
            }
        }

        self.event_queue.dispatch_pending(&mut self.state)?;
        if self.state.device_finished {
            return Err(ClipboardError::ChannelClosed);
        }
        self.drain_pending_pipes();
        Ok(std::mem::take(&mut self.state.events))
    }

    fn drain_ready_pipes_nonblocking(&mut self) {
        if self.state.pending_receives.is_empty() {
            return;
        }
        // Flush queued `offer.receive(mime, write_fd)` requests before reading `read_fd`.
        let _ = self.conn.flush();

        let now = Instant::now();
        let mut scratch = [0_u8; 32 * 1024];
        let mut still_pending = Vec::with_capacity(self.state.pending_receives.len());

        for mut item in std::mem::take(&mut self.state.pending_receives) {
            if now >= item.deadline {
                tracing::debug!(mime = %item.mime_type, "clipboard pipe read timed out");
                continue;
            }
            let mut finished = false;
            loop {
                // SAFETY: `item.read_fd` is a valid non-blocking FD and `scratch` is stack memory.
                let n = unsafe {
                    libc::read(
                        item.read_fd.as_raw_fd(),
                        scratch.as_mut_ptr().cast::<libc::c_void>(),
                        scratch.len(),
                    )
                };
                if n > 0 {
                    let chunk_len = n as usize;
                    if item.buf.len().saturating_add(chunk_len) > MAX_CLIPBOARD_BYTES {
                        tracing::warn!(
                            mime = %item.mime_type,
                            limit = MAX_CLIPBOARD_BYTES,
                            "ignoring clipboard selection exceeding 16 MiB cap"
                        );
                        self.state.events.push(ClipboardEvent::OversizeRejected {
                            mime_type: item.mime_type.clone(),
                            limit_bytes: MAX_CLIPBOARD_BYTES,
                        });
                        finished = true;
                        break;
                    }
                    item.buf.extend_from_slice(&scratch[..chunk_len]);
                    continue;
                }
                if n == 0 {
                    if !item.buf.is_empty() {
                        self.state.events.push(ClipboardEvent::SelectionCaptured {
                            kind: item.kind,
                            mime_type: item.mime_type.clone(),
                            bytes: std::mem::take(&mut item.buf),
                        });
                    }
                    finished = true;
                    break;
                }

                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                tracing::debug!(mime = %item.mime_type, error = %err, "clipboard pipe read aborted");
                finished = true;
                break;
            }

            if !finished {
                still_pending.push(item);
            }
        }
        self.state.pending_receives = still_pending;
    }

    fn drain_pending_pipes(&mut self) {
        if self.state.pending_receives.is_empty() {
            return;
        }
        // CRITICAL: Flush queued `offer.receive(mime, write_fd)` requests before reading `read_fd`!
        let _ = self.conn.flush();

        let receives = std::mem::take(&mut self.state.pending_receives);
        for item in receives {
            let timeout = item.deadline.saturating_duration_since(Instant::now());
            match read_nonblocking_pipe_bounded(item.read_fd, MAX_CLIPBOARD_BYTES, timeout) {
                Ok(BoundedReadOutcome::Complete(bytes)) => {
                    if !bytes.is_empty() {
                        self.state.events.push(ClipboardEvent::SelectionCaptured {
                            kind: item.kind,
                            mime_type: item.mime_type,
                            bytes,
                        });
                    }
                }
                Ok(BoundedReadOutcome::Oversize) => {
                    tracing::warn!(
                        mime = %item.mime_type,
                        limit = MAX_CLIPBOARD_BYTES,
                        "ignoring clipboard selection exceeding 16 MiB cap"
                    );
                    self.state.events.push(ClipboardEvent::OversizeRejected {
                        mime_type: item.mime_type,
                        limit_bytes: MAX_CLIPBOARD_BYTES,
                    });
                }
                Err(err) => {
                    tracing::debug!(mime = %item.mime_type, error = %err, "clipboard pipe read aborted");
                }
            }
        }
    }
}

enum DaemonCommand {
    SetClipboard { mime: String, bytes: Vec<u8> },
    ClearClipboard,
    Shutdown,
}

/// Async-friendly handle to a dedicated background Wayland clipboard daemon thread.
pub struct ClipboardDaemonHandle {
    cmd_tx: std_mpsc::Sender<DaemonCommand>,
    wakeup_write: OwnedFd,
    protocol: DataControlProtocol,
    join_handle: Option<JoinHandle<()>>,
}

impl ClipboardDaemonHandle {
    /// Spawn the native Wayland clipboard listener & publisher thread, returning the control handle
    /// and a Tokio `UnboundedReceiver<ClipboardEvent>` stream.
    pub fn spawn() -> Result<(Self, mpsc::UnboundedReceiver<ClipboardEvent>), ClipboardError> {
        let (wakeup_read, wakeup_write) = create_nonblocking_pipe()?;
        let (cmd_tx, cmd_rx) = std_mpsc::channel::<DaemonCommand>();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel::<ClipboardEvent>();
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<DataControlProtocol, ClipboardError>>(1);

        let join_handle = thread::Builder::new()
            .name("selandia-wl-clipboard".to_string())
            .spawn(move || {
                let mut engine = match ClipboardEngine::connect() {
                    Ok(mut eng) => {
                        let proto = eng.active_protocol();
                        let initial = std::mem::take(&mut eng.state.events);
                        let _ = init_tx.send(Ok(proto));
                        for ev in initial {
                            let _ = evt_tx.send(ev);
                        }
                        eng
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                let mut drain_buf = [0_u8; 64];
                let mut prepare_spin_streak = 0_u32;
                loop {
                    // Drain any queued commands before sleeping on poll.
                    loop {
                        match cmd_rx.try_recv() {
                            Ok(DaemonCommand::SetClipboard { mime, bytes }) => {
                                if let Err(err) = engine.set_clipboard(&mime, bytes) {
                                    tracing::warn!(error = %err, "failed to publish clipboard selection");
                                }
                            }
                            Ok(DaemonCommand::ClearClipboard) => {
                                if let Err(err) = engine.clear_clipboard() {
                                    tracing::warn!(error = %err, "failed to clear clipboard selection");
                                }
                            }
                            Ok(DaemonCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                            Err(TryRecvError::Empty) => break,
                        }
                    }

                    // Dispatch any buffered Wayland events & ready pipes before `prepare_read()`.
                    if let Err(err) = engine.event_queue.dispatch_pending(&mut engine.state) {
                        tracing::warn!(error = %err, "Wayland clipboard dispatch error");
                        break;
                    }
                    if engine.state.device_finished {
                        break;
                    }
                    engine.drain_ready_pipes_nonblocking();
                    for ev in std::mem::take(&mut engine.state.events) {
                        if evt_tx.send(ev).is_err() {
                            return;
                        }
                    }

                    if engine.state.device_finished {
                        break;
                    }
                    let _ = engine.conn.flush();
                    let Some(read_guard) = engine.event_queue.prepare_read() else {
                        // Avoid hot CPU spin if `prepare_read()` repeatedly sees pending events.
                        prepare_spin_streak = prepare_spin_streak.saturating_add(1);
                        if prepare_spin_streak >= 8 {
                            thread::sleep(Duration::from_millis(1));
                        }
                        continue;
                    };
                    prepare_spin_streak = 0;
                    let wl_fd = engine.as_fd().as_raw_fd();
                    let mut pfds = Vec::with_capacity(2 + engine.state.pending_receives.len());
                    pfds.push(libc::pollfd {
                        fd: wl_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    });
                    pfds.push(libc::pollfd {
                        fd: wakeup_read.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    });
                    let now = Instant::now();
                    let mut timeout_ms: i32 = -1;
                    for pending in &engine.state.pending_receives {
                        pfds.push(libc::pollfd {
                            fd: pending.read_fd.as_raw_fd(),
                            events: libc::POLLIN | libc::POLLHUP,
                            revents: 0,
                        });
                        let rem = pending
                            .deadline
                            .saturating_duration_since(now)
                            .as_millis()
                            .clamp(1, i32::MAX as u128) as i32;
                        timeout_ms = if timeout_ms < 0 { rem } else { timeout_ms.min(rem) };
                    }

                    // SAFETY: All `pfds` descriptors (`wl_fd`, `wakeup_read`, `pending_receives`) are valid open FDs.
                    let prc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as _, timeout_ms) };
                    if prc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }

                    if (pfds[1].revents & libc::POLLIN) != 0 {
                        // Drain wakeup pipe bytes.
                        // SAFETY: `wakeup_read` is valid and `drain_buf` is writable stack memory.
                        unsafe {
                            while libc::read(
                                wakeup_read.as_raw_fd(),
                                drain_buf.as_mut_ptr().cast::<libc::c_void>(),
                                drain_buf.len(),
                            ) > 0
                            {}
                        }
                    }

                    if (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                        match read_guard.read() {
                            Ok(_) => {}
                            Err(wayland_client::backend::WaylandError::Io(err))
                                if err.kind() == io::ErrorKind::WouldBlock => {}
                            Err(err) => {
                                tracing::warn!(error = %err, "Wayland clipboard socket closed");
                                break;
                            }
                        }
                    } else {
                        drop(read_guard);
                    }

                    if let Err(err) = engine.event_queue.dispatch_pending(&mut engine.state) {
                        tracing::warn!(error = %err, "Wayland clipboard dispatch error");
                        break;
                    }
                    if engine.state.device_finished {
                        break;
                    }
                    engine.drain_ready_pipes_nonblocking();
                    for ev in std::mem::take(&mut engine.state.events) {
                        if evt_tx.send(ev).is_err() {
                            return;
                        }
                    }
                }
            })?;

        let protocol = init_rx
            .recv()
            .map_err(|_| ClipboardError::ChannelClosed)??;

        Ok((
            Self {
                cmd_tx,
                wakeup_write,
                protocol,
                join_handle: Some(join_handle),
            },
            evt_rx,
        ))
    }

    /// Negotiated Wayland data-control protocol (`ExtV1` or `ZwlrV1`).
    pub const fn active_protocol(&self) -> DataControlProtocol {
        self.protocol
    }

    /// Publish `bytes` with `mime` to the Wayland clipboard and keep the selection alive until replaced.
    pub fn set_clipboard(&self, mime: impl Into<String>, bytes: Vec<u8>) -> Result<(), ClipboardError> {
        if bytes.len() > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::PayloadTooLarge {
                size: bytes.len(),
                limit: MAX_CLIPBOARD_BYTES,
            });
        }
        self.cmd_tx
            .send(DaemonCommand::SetClipboard {
                mime: mime.into(),
                bytes,
            })
            .map_err(|_| ClipboardError::ChannelClosed)?;
        self.poke_wakeup();
        Ok(())
    }

    /// Clear the active Wayland clipboard selection.
    pub fn clear_clipboard(&self) -> Result<(), ClipboardError> {
        self.cmd_tx
            .send(DaemonCommand::ClearClipboard)
            .map_err(|_| ClipboardError::ChannelClosed)?;
        self.poke_wakeup();
        Ok(())
    }

    /// Cleanly stop the background clipboard thread.
    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(DaemonCommand::Shutdown);
        self.poke_wakeup();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }

    fn poke_wakeup(&self) {
        let byte = [1_u8];
        // SAFETY: `wakeup_write` is a valid non-blocking pipe FD and `byte` is 1 byte.
        unsafe {
            let _ = libc::write(
                self.wakeup_write.as_raw_fd(),
                byte.as_ptr().cast::<libc::c_void>(),
                1,
            );
        }
    }
}

impl Drop for ClipboardDaemonHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct PipeSenderSlot;

impl Drop for PipeSenderSlot {
    fn drop(&mut self) {
        ACTIVE_PIPE_SENDERS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_pipe_sender_slot() -> Option<PipeSenderSlot> {
    let mut cur = ACTIVE_PIPE_SENDERS.load(Ordering::Acquire);
    loop {
        if cur >= MAX_CONCURRENT_PIPE_SENDERS {
            return None;
        }
        match ACTIVE_PIPE_SENDERS.compare_exchange_weak(
            cur,
            cur + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Some(PipeSenderSlot),
            Err(actual) => cur = actual,
        }
    }
}

fn spawn_async_pipe_sender(fd: OwnedFd, mime_type: String, pub_sel: PublishedSelection) {
    let req_norm = normalize_mime_for_match(&mime_type);
    if !pub_sel
        .mimes
        .iter()
        .any(|m| normalize_mime_for_match(m) == req_norm)
    {
        // Recipient asked for an unadvertised MIME; dropping `fd` closes it immediately.
        return;
    }
    let Some(slot) = try_acquire_pipe_sender_slot() else {
        tracing::warn!(
            cap = MAX_CONCURRENT_PIPE_SENDERS,
            "dropping excess clipboard Send request"
        );
        return;
    };
    let bytes = std::sync::Arc::clone(&pub_sel.bytes);
    if thread::Builder::new()
        .name("selandia-clip-send".to_string())
        .spawn(move || {
            let _slot = slot;
            let _ = write_nonblocking_pipe_all(fd, &bytes, PIPE_WRITE_TIMEOUT);
        })
        .is_err()
    {
        // `slot` drops cleanly here if spawn fails.
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(
                        name,
                        version.min(8),
                        qh,
                        (),
                    ));
                }
                "ext_data_control_manager_v1" if state.ext_manager.is_none() => {
                    state.ext_manager = Some(registry.bind::<ExtDataControlManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwlr_data_control_manager_v1" if state.zwlr_manager.is_none() => {
                    state.zwlr_manager = Some(registry.bind::<ZwlrDataControlManagerV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(ClipboardWaylandState: ignore wl_seat::WlSeat);
delegate_noop!(ClipboardWaylandState: ExtDataControlManagerV1);
delegate_noop!(ClipboardWaylandState: ZwlrDataControlManagerV1);

impl Dispatch<ExtDataControlDeviceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                register_data_offer(&mut state.offer_mimes, id.id());
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                if let Some(prev) = state.current_ext_offer.take() {
                    state.offer_mimes.remove(&prev.id());
                    prev.destroy();
                }
                let Some(offer) = id else {
                    state.pending_own_echo_tokens.clear();
                    state.events.push(ClipboardEvent::Cleared);
                    return;
                };

                let mimes = state
                    .offer_mimes
                    .remove(&offer.id())
                    .unwrap_or_default();

                if should_skip_selection_common(state, &mimes) {
                    state.current_ext_offer = Some(offer);
                    return;
                }

                if is_secret_selection(&mimes, None) {
                    tracing::debug!("ignoring secret selection advertising x-kde-passwordManagerHint");
                    offer.destroy();
                    state.events.push(ClipboardEvent::SecretIgnored);
                    return;
                }

                if let Some((kind, chosen_mime)) = select_preferred_mime(&mimes)
                    && let Ok((read_fd, write_fd)) = create_nonblocking_pipe()
                {
                    offer.receive(chosen_mime.clone(), write_fd.as_fd());
                    drop(write_fd);
                    push_pending_receive(state, kind, chosen_mime, read_fd);
                }
                state.current_ext_offer = Some(offer);
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                state.offer_mimes.remove(&offer.id());
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                handle_device_finished(state);
            }
            _ => {}
        }
    }

    event_created_child!(ClipboardWaylandState, ExtDataControlDeviceV1, [
        EXT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            record_offer_mime(&mut state.offer_mimes, offer.id(), mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                if let Some((ActiveSource::Ext(active), pub_sel)) = &state.active_source
                    && active.id() == source.id()
                {
                    spawn_async_pipe_sender(fd, mime_type, pub_sel.clone());
                }
            }
            ext_data_control_source_v1::Event::Cancelled => {
                source.destroy();
                if let Some((ActiveSource::Ext(active), _)) = &state.active_source
                    && active.id() == source.id()
                {
                    state.active_source = None;
                    state.pending_own_echo_tokens.clear();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                register_data_offer(&mut state.offer_mimes, id.id());
            }
            zwlr_data_control_device_v1::Event::Selection { id } => {
                if let Some(prev) = state.current_zwlr_offer.take() {
                    state.offer_mimes.remove(&prev.id());
                    prev.destroy();
                }
                let Some(offer) = id else {
                    state.pending_own_echo_tokens.clear();
                    state.events.push(ClipboardEvent::Cleared);
                    return;
                };

                let mimes = state
                    .offer_mimes
                    .remove(&offer.id())
                    .unwrap_or_default();

                if should_skip_selection_common(state, &mimes) {
                    state.current_zwlr_offer = Some(offer);
                    return;
                }

                if is_secret_selection(&mimes, None) {
                    tracing::debug!("ignoring secret zwlr selection advertising x-kde-passwordManagerHint");
                    offer.destroy();
                    state.events.push(ClipboardEvent::SecretIgnored);
                    return;
                }

                if let Some((kind, chosen_mime)) = select_preferred_mime(&mimes)
                    && let Ok((read_fd, write_fd)) = create_nonblocking_pipe()
                {
                    offer.receive(chosen_mime.clone(), write_fd.as_fd());
                    drop(write_fd);
                    push_pending_receive(state, kind, chosen_mime, read_fd);
                }
                state.current_zwlr_offer = Some(offer);
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                state.offer_mimes.remove(&offer.id());
                offer.destroy();
            }
            zwlr_data_control_device_v1::Event::Finished => {
                handle_device_finished(state);
            }
            _ => {}
        }
    }

    event_created_child!(ClipboardWaylandState, ZwlrDataControlDeviceV1, [
        ZWLR_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        offer: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
            record_offer_mime(&mut state.offer_mimes, offer.id(), mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        source: &ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                if let Some((ActiveSource::Zwlr(active), pub_sel)) = &state.active_source
                    && active.id() == source.id()
                {
                    spawn_async_pipe_sender(fd, mime_type, pub_sel.clone());
                }
            }
            zwlr_data_control_source_v1::Event::Cancelled => {
                source.destroy();
                if let Some((ActiveSource::Zwlr(active), _)) = &state.active_source
                    && active.id() == source.id()
                {
                    state.active_source = None;
                    state.pending_own_echo_tokens.clear();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_password_manager_selections_are_detected_and_ignored() {
        let secret_mimes = vec![
            "text/plain;charset=utf-8".to_string(),
            "UTF8_STRING".to_string(),
            "x-kde-passwordManagerHint".to_string(),
        ];
        assert!(is_secret_selection(&secret_mimes, None));
        assert!(is_secret_selection(&secret_mimes, Some(b"secret")));
        assert!(!is_secret_selection(&secret_mimes, Some(b"public")));

        let normal_mimes = vec![
            "text/plain;charset=utf-8".to_string(),
            "UTF8_STRING".to_string(),
        ];
        assert!(!is_secret_selection(&normal_mimes, None));
    }

    #[test]
    fn mime_selection_prioritizes_lossless_images_and_utf8_text() {
        let img_mimes = vec![
            "text/uri-list".to_string(),
            "image/jpeg".to_string(),
            "image/png".to_string(),
        ];
        assert_eq!(
            select_preferred_mime(&img_mimes),
            Some((ClipboardContentKind::Image, "image/png".to_string()))
        );

        let txt_mimes = vec!["STRING".to_string(), "text/plain;charset=utf-8".to_string()];
        assert_eq!(
            select_preferred_mime(&txt_mimes),
            Some((
                ClipboardContentKind::Text,
                "text/plain;charset=utf-8".to_string()
            ))
        );

        // Space after semicolon & uppercase parameter tokens (common in GTK/Chromium) must match priority 0.
        let spaced_mimes = vec![
            "text/plain".to_string(),
            "text/plain; charset=UTF-8".to_string(),
        ];
        assert_eq!(
            select_preferred_mime(&spaced_mimes),
            Some((
                ClipboardContentKind::Text,
                "text/plain; charset=UTF-8".to_string()
            ))
        );
    }

    #[test]
    fn nonblocking_pipe_transfer_enforces_exact_cap_and_roundtrips() {
        let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
        let payload = b"Selandia Nyx native clipboard roundtrip \xF0\x9F\x90\xBE".to_vec();
        write_nonblocking_pipe_all(write_fd, &payload, Duration::from_secs(1)).unwrap();

        let outcome = read_nonblocking_pipe_bounded(read_fd, 1024, Duration::from_secs(1)).unwrap();
        assert_eq!(outcome, BoundedReadOutcome::Complete(payload));

        // Verify oversize cap rejects payloads > limit without unbounded allocation.
        let (read_over, write_over) = create_nonblocking_pipe().unwrap();
        let big = vec![0xAA_u8; 4096];
        write_nonblocking_pipe_all(write_over, &big, Duration::from_secs(1)).unwrap();
        let over_outcome =
            read_nonblocking_pipe_bounded(read_over, 1024, Duration::from_secs(1)).unwrap();
        assert_eq!(over_outcome, BoundedReadOutcome::Oversize);
    }

    #[test]
    fn write_broken_pipe_epipe_and_empty_pipe_eof_exit_cleanly() {
        // Recipient drops read end before writer writes -> EPIPE returns Ok(()) cleanly without panic.
        let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
        drop(read_fd);
        let payload = vec![0x42_u8; 4096];
        write_nonblocking_pipe_all(write_fd, &payload, Duration::from_millis(200)).unwrap();

        // Empty selection where writer closes immediately -> Complete(empty)
        let (empty_read, empty_write) = create_nonblocking_pipe().unwrap();
        drop(empty_write);
        let empty = read_nonblocking_pipe_bounded(empty_read, 1024, Duration::from_millis(200)).unwrap();
        assert_eq!(empty, BoundedReadOutcome::Complete(Vec::new()));
    }

    #[test]
    fn self_echo_token_and_pending_receive_cap_prevent_race_and_fd_exhaustion() {
        let mut tokens = VecDeque::new();
        let tok = next_echo_token();
        tokens.push_back(tok.clone());

        // Concurrent third-party copy with identical plain-text MIMEs (no token) is NOT swallowed.
        let external = vec![
            "text/plain;charset=utf-8".to_string(),
            "text/plain".to_string(),
        ];
        assert!(!consume_own_echo_token(&external, &mut tokens));
        assert_eq!(tokens.len(), 1);

        // Our own echoed offer carrying the exact sentinel token IS suppressed and consumed once.
        let echoed = vec!["text/plain;charset=utf-8".to_string(), tok];
        assert!(consume_own_echo_token(&echoed, &mut tokens));
        assert!(tokens.is_empty());

        // Pushing beyond `MAX_PENDING_RECEIVES` strictly caps queue length (zero EMFILE risk).
        let mut state = ClipboardWaylandState::new();
        for i in 0..(MAX_PENDING_RECEIVES + 10) {
            let (r, _w) = create_nonblocking_pipe().unwrap();
            push_pending_receive(
                &mut state,
                ClipboardContentKind::Text,
                format!("text/plain;{i}"),
                r,
            );
        }
        assert_eq!(state.pending_receives.len(), MAX_PENDING_RECEIVES);
        assert_eq!(
            state.pending_receives.first().unwrap().mime_type,
            "text/plain;10"
        );

        // `Event::Finished` clears tracked state and flags daemon exit cleanly.
        handle_device_finished(&mut state);
        assert!(state.device_finished);
        assert!(state.active_device.is_none());
        assert!(state.offer_mimes.is_empty());
        assert!(state.pending_own_echo_tokens.is_empty());
    }
}
