//! Wayland clipboard engine state machine (`ClipboardWaylandState`) and synchronous driver
//! (`ClipboardEngine`).
//!
//! - **What this file owns**: `PublishedSelection`, `ActiveDevice`, `ActiveSource`,
//!   `PendingReceive`, receive/echo-token bounded queue helpers, `ClipboardWaylandState`, and
//!   `ClipboardEngine` (`connect`, `from_connection`, `set_clipboard`, `clear_clipboard`,
//!   `dispatch_timeout`, `drain_ready_pipes_nonblocking`, `drain_pending_pipes`).
//! - **Safety invariants**: Preserves `// SAFETY:` proofs on `libc::poll` and `libc::read`,
//!   bounds in-flight receive pipes (`MAX_PENDING_RECEIVES`), and flushes `offer.receive`
//!   before draining pipes.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_seat;
use wayland_client::{Connection, EventQueue, QueueHandle};

use crate::official::ext_data_control_v1::{
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::ExtDataControlSourceV1,
};
use crate::wlr::zwlr_data_control_v1::{
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
};

use super::pipe_io::{BoundedReadOutcome, read_nonblocking_pipe_bounded};
use super::protocol_mime::{
    ClipboardContentKind, ClipboardError, ClipboardEvent, DataControlProtocol,
    MAX_CLIPBOARD_BYTES, MAX_PENDING_ECHO_TOKENS, MAX_PENDING_RECEIVES, MAX_TOTAL_PENDING_BYTES,
    MAX_TRACKED_OFFERS, PIPE_READ_TIMEOUT, expand_published_mimes, is_safe_mime_type,
    next_echo_token,
};

#[derive(Clone)]
pub(super) struct PublishedSelection {
    pub mimes: Vec<String>,
    pub bytes: std::sync::Arc<[u8]>,
}

pub(super) enum ActiveDevice {
    Ext(ExtDataControlDeviceV1),
    Zwlr(ZwlrDataControlDeviceV1),
}

pub(super) enum ActiveSource {
    Ext(ExtDataControlSourceV1),
    Zwlr(ZwlrDataControlSourceV1),
}

pub(super) struct PendingReceive {
    pub kind: ClipboardContentKind,
    pub mime_type: String,
    pub read_fd: OwnedFd,
    pub buf: Vec<u8>,
    pub deadline: Instant,
}

pub(super) fn push_pending_receive(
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
/// Using an exact per-publish sentinel MIME (`x-niridesk-self-<pid>-<seq>`) prevents a race where
/// another application copies plain text (`text/plain`) right after `set_clipboard` and gets
/// swallowed by a loose overlapping-MIME match.
pub(super) fn consume_own_echo_token(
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
pub(super) fn register_data_offer(
    offer_mimes: &mut HashMap<ObjectId, Vec<String>>,
    offer_id: ObjectId,
) {
    if !offer_mimes.contains_key(&offer_id) && offer_mimes.len() >= MAX_TRACKED_OFFERS {
        tracing::debug!(
            cap = MAX_TRACKED_OFFERS,
            "ignoring excess Wayland data offer metadata at cap"
        );
        return;
    }
    offer_mimes.entry(offer_id).or_default();
}

pub(super) fn handle_device_finished(state: &mut ClipboardWaylandState) {
    tracing::warn!("Wayland data-control device finished; terminating clipboard watcher");
    state.active_device = None;
    state.active_source = None;
    state.offer_mimes.clear();
    state.pending_receives.clear();
    state.pending_own_echo_tokens.clear();
    state.device_finished = true;
}

pub(super) fn should_skip_selection_common(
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

pub(super) struct ClipboardWaylandState {
    pub seat: Option<wl_seat::WlSeat>,
    pub ext_manager: Option<ExtDataControlManagerV1>,
    pub zwlr_manager: Option<ZwlrDataControlManagerV1>,
    pub active_device: Option<ActiveDevice>,
    pub active_source: Option<(ActiveSource, PublishedSelection)>,
    pub offer_mimes: HashMap<ObjectId, Vec<String>>,
    pub current_ext_offer: Option<ExtDataControlOfferV1>,
    pub current_zwlr_offer: Option<ZwlrDataControlOfferV1>,
    pub pending_receives: Vec<PendingReceive>,
    pub events: Vec<ClipboardEvent>,
    pub suppress_self_selection_reads: bool,
    pub pending_own_echo_tokens: VecDeque<String>,
    pub device_finished: bool,
}

impl ClipboardWaylandState {
    pub(super) fn new() -> Self {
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
    pub(super) conn: Connection,
    pub(super) event_queue: EventQueue<ClipboardWaylandState>,
    qh: QueueHandle<ClipboardWaylandState>,
    pub(super) state: ClipboardWaylandState,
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
        if self.state.device_finished {
            return Err(ClipboardError::ChannelClosed);
        }
        if bytes.len() > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::PayloadTooLarge {
                size: bytes.len(),
                limit: MAX_CLIPBOARD_BYTES,
            });
        }
        if !mime.trim().is_empty() && !is_safe_mime_type(mime.trim()) {
            return Err(ClipboardError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid clipboard MIME type",
            )));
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

        match (&self.state.active_device, &self.state.ext_manager, &self.state.zwlr_manager) {
            (Some(ActiveDevice::Ext(dev)), Some(mgr), _) => {
                let src = mgr.create_data_source(&self.qh, ());
                for m in &mimes {
                    src.offer(m.clone());
                }
                src.offer(echo_token.clone());
                dev.set_selection(Some(&src));
                self.state.active_source = Some((ActiveSource::Ext(src), published));
            }
            (Some(ActiveDevice::Zwlr(dev)), _, Some(mgr)) => {
                let src = mgr.create_data_source(&self.qh, ());
                for m in &mimes {
                    src.offer(m.clone());
                }
                src.offer(echo_token.clone());
                dev.set_selection(Some(&src));
                self.state.active_source = Some((ActiveSource::Zwlr(src), published));
            }
            _ => return Err(ClipboardError::UnsupportedCompositor),
        }
        while self.state.pending_own_echo_tokens.len() >= MAX_PENDING_ECHO_TOKENS {
            self.state.pending_own_echo_tokens.pop_front();
        }
        self.state.pending_own_echo_tokens.push_back(echo_token);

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
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(ClipboardError::Io(err));
                }
            } else if rc > 0
                && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL))
                    != 0
            {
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

    fn push_oversize(&mut self, mime_type: String) {
        tracing::warn!(mime = %mime_type, limit = MAX_CLIPBOARD_BYTES, "ignoring clipboard selection exceeding 16 MiB cap");
        self.state.events.push(ClipboardEvent::OversizeRejected {
            mime_type,
            limit_bytes: MAX_CLIPBOARD_BYTES,
        });
    }

    pub(super) fn drain_ready_pipes_nonblocking(&mut self) {
        if self.state.pending_receives.is_empty() {
            return;
        }
        // Flush queued `offer.receive(mime, write_fd)` requests before reading `read_fd`.
        let _ = self.conn.flush();

        let now = Instant::now();
        let mut scratch = [0_u8; 32 * 1024];
        let receives = std::mem::take(&mut self.state.pending_receives);
        let mut total_bytes: usize = receives.iter().map(|p| p.buf.len()).sum();
        let mut still_pending = Vec::with_capacity(receives.len());

        for mut item in receives {
            if now >= item.deadline {
                total_bytes = total_bytes.saturating_sub(item.buf.len());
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
                    if item.buf.len().checked_add(chunk_len).is_none_or(|t| t > MAX_CLIPBOARD_BYTES) {
                        self.push_oversize(item.mime_type.clone());
                        finished = true;
                        break;
                    }
                    if total_bytes.checked_add(chunk_len).is_none_or(|t| t > MAX_TOTAL_PENDING_BYTES)
                        || item.buf.try_reserve(chunk_len).is_err()
                    {
                        tracing::warn!(mime = %item.mime_type, "dropping clipboard receive at aggregate buffer cap");
                        finished = true;
                        break;
                    }
                    item.buf.extend_from_slice(&scratch[..chunk_len]);
                    total_bytes = total_bytes.saturating_add(chunk_len);
                    if Instant::now() >= item.deadline {
                        finished = true;
                        break;
                    }
                    continue;
                }
                if n == 0 {
                    let bytes = std::mem::take(&mut item.buf);
                    total_bytes = total_bytes.saturating_sub(bytes.len());
                    if !bytes.is_empty() {
                        self.state.events.push(ClipboardEvent::SelectionCaptured {
                            kind: item.kind,
                            mime_type: item.mime_type.clone(),
                            bytes,
                        });
                    }
                    finished = true;
                    break;
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted { continue; }
                if err.kind() == io::ErrorKind::WouldBlock { break; }
                tracing::debug!(mime = %item.mime_type, error = %err, "clipboard pipe read aborted");
                finished = true;
                break;
            }
            if finished { total_bytes = total_bytes.saturating_sub(item.buf.len()); }
            else { still_pending.push(item); }
        }
        self.state.pending_receives = still_pending;
    }

    fn drain_pending_pipes(&mut self) {
        if self.state.pending_receives.is_empty() { return; }
        // CRITICAL: Flush queued `offer.receive(mime, write_fd)` requests before reading `read_fd`!
        let _ = self.conn.flush();
        for item in std::mem::take(&mut self.state.pending_receives) {
            let timeout = item.deadline.saturating_duration_since(Instant::now());
            match read_nonblocking_pipe_bounded(item.read_fd, MAX_CLIPBOARD_BYTES, timeout) {
                Ok(BoundedReadOutcome::Complete(bytes)) if !bytes.is_empty() => {
                    self.state.events.push(ClipboardEvent::SelectionCaptured {
                        kind: item.kind,
                        mime_type: item.mime_type,
                        bytes,
                    });
                }
                Ok(BoundedReadOutcome::Complete(_)) => {}
                Ok(BoundedReadOutcome::Oversize) => self.push_oversize(item.mime_type),
                Err(err) => tracing::debug!(mime = %item.mime_type, error = %err, "clipboard pipe read aborted"),
            }
        }
    }
}
