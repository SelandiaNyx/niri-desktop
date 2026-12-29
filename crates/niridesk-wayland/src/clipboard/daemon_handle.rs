//! Async-friendly background thread handle (`ClipboardDaemonHandle`) for Wayland clipboard I/O.
//!
//! - **What this file owns**: `DaemonCommand`, `ClipboardDaemonHandle`, its `poll()` wakeup loop,
//!   `set_clipboard`, `clear_clipboard`, `shutdown`, and `Drop`.
//! - **Safety invariants**: Preserves `// SAFETY:` proofs on `libc::poll`, wakeup `libc::read`, and
//!   wakeup `libc::write`; avoids spin loops when `prepare_read()` repeatedly observes pending data.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self as std_mpsc, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::engine::ClipboardEngine;
use super::pipe_io::create_nonblocking_pipe;
use super::protocol_mime::{
    ClipboardError, ClipboardEvent, DataControlProtocol, MAX_CLIPBOARD_BYTES, is_safe_mime_type,
};
use super::publication::{Publication, SelectionReceipt};

// Even a stalled compositor cannot retain more than two pending selections.
// Shutdown bypasses this queue and remains deliverable at capacity.
const PENDING_COMMANDS: usize = 2;
const CONNECT_LIMIT: Duration = Duration::from_secs(3);
const EXIT_LIMIT: Duration = Duration::from_millis(400);

enum DaemonCommand {
    SetClipboard {
        mime: String,
        bytes: Vec<u8>,
        owner: Option<Publication>,
    },
    ClearClipboard,
}

/// Async-friendly handle to a dedicated background Wayland clipboard daemon thread.
pub struct ClipboardDaemonHandle {
    cmd_tx: std_mpsc::SyncSender<DaemonCommand>,
    stop: Arc<AtomicBool>,
    exited: Mutex<std_mpsc::Receiver<()>>,
    wakeup_write: OwnedFd,
    protocol: DataControlProtocol,
    join_handle: Option<JoinHandle<()>>,
}

impl ClipboardDaemonHandle {
    /// Deliver on the Wayland thread. The sink must not block or call back into
    /// the engine. Returning false indicates that its receiver has gone away.
    pub fn spawn(
        mut deliver: impl FnMut(ClipboardEvent) -> bool + Send + 'static,
    ) -> Result<Self, ClipboardError> {
        let (wakeup_read, wakeup_write) = create_nonblocking_pipe()?;
        let (cmd_tx, cmd_rx) = std_mpsc::sync_channel::<DaemonCommand>(PENDING_COMMANDS);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let (life, exited) = std_mpsc::sync_channel::<()>(0);
        let (init_tx, init_rx) =
            std_mpsc::sync_channel::<Result<DataControlProtocol, ClipboardError>>(1);

        let join_handle = thread::Builder::new()
            .name("niridesk-wl-clipboard".to_string())
            .spawn(move || {
                // Declared first, dropped last, including on an early return.
                let _life = life;
                let mut engine = match ClipboardEngine::connect() {
                    Ok(mut eng) => {
                        let proto = eng.active_protocol();
                        let initial = std::mem::take(&mut eng.state.events);
                        if init_tx.send(Ok(proto)).is_err() {
                            return;
                        }
                        for ev in initial {
                            if !deliver(ev) {
                                return;
                            }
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
                while !stopping.load(Ordering::Acquire) {
                    // Give incoming selection/cancellation events a turn even
                    // under continuous publication. Never sleep with a backlog
                    // after draining wake bytes for more than one command.
                    let mut drained = 0;
                    for _ in 0..PENDING_COMMANDS {
                        if stopping.load(Ordering::Acquire) { return; }
                        match cmd_rx.try_recv() {
                            Ok(DaemonCommand::SetClipboard { mime, bytes, owner }) => {
                                if let Err(err) = engine.publish(&mime, bytes, owner) {
                                    tracing::warn!(error = %err, "failed to publish clipboard selection");
                                }
                            }
                            Ok(DaemonCommand::ClearClipboard) => {
                                if let Err(err) = engine.clear_clipboard() {
                                    tracing::warn!(error = %err, "failed to clear clipboard selection");
                                }
                            }
                            Err(TryRecvError::Disconnected) => return,
                            Err(TryRecvError::Empty) => break,
                        }
                        drained += 1;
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
                        if !deliver(ev) {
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
                    let wl_fd = read_guard.connection_fd().as_raw_fd();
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
                    let mut timeout_ms: i32 = if drained == PENDING_COMMANDS { 0 } else { -1 };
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
                    let prc = unsafe {
                        libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms)
                    };
                    if prc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }

                    if (pfds[1].revents & libc::POLLIN) != 0 {
                        // Drain wakeup pipe bytes with a bounded loop so a poke flood cannot starve dispatch.
                        for _ in 0..16 {
                            // SAFETY: `wakeup_read` is valid and `drain_buf` is writable stack memory.
                            let n = unsafe {
                                libc::read(
                                    wakeup_read.as_raw_fd(),
                                    drain_buf.as_mut_ptr().cast::<libc::c_void>(),
                                    drain_buf.len(),
                                )
                            };
                            if n <= 0 {
                                break;
                            }
                        }
                    }

                    if (pfds[0].revents
                        & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL))
                        != 0
                    {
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
                        if !deliver(ev) {
                            return;
                        }
                    }
                }
            })?;

        let protocol = init_rx.recv_timeout(CONNECT_LIMIT).map_err(|err| {
            stop.store(true, Ordering::Release);
            match err {
                std_mpsc::RecvTimeoutError::Timeout => ClipboardError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "clipboard initialization timed out",
                )),
                std_mpsc::RecvTimeoutError::Disconnected => ClipboardError::ChannelClosed,
            }
        })??;

        Ok(Self {
            cmd_tx,
            stop,
            exited: Mutex::new(exited),
            wakeup_write,
            protocol,
            join_handle: Some(join_handle),
        })
    }

    /// Negotiated Wayland data-control protocol (`ExtV1` or `ZwlrV1`).
    pub const fn active_protocol(&self) -> DataControlProtocol {
        self.protocol
    }

    /// Publish `bytes` with `mime` to the Wayland clipboard and keep the selection alive until replaced.
    pub fn set_clipboard(
        &self,
        mime: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<(), ClipboardError> {
        self.publish(mime.into(), bytes, None)
    }

    /// Request clipboard ownership with an explicit compositor acknowledgement.
    pub fn set_tracked(
        &self,
        mime: String,
        bytes: Vec<u8>,
    ) -> Result<SelectionReceipt, ClipboardError> {
        let (owner, receipt) = Publication::pair();
        self.publish(mime, bytes, Some(owner))?;
        Ok(receipt)
    }

    fn publish(
        &self,
        mime: String,
        bytes: Vec<u8>,
        owner: Option<Publication>,
    ) -> Result<(), ClipboardError> {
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
        let bytes = if bytes.capacity() > MAX_CLIPBOARD_BYTES {
            bytes.into_boxed_slice().into_vec()
        } else {
            bytes
        };
        self.submit(DaemonCommand::SetClipboard {
            mime: mime.trim().to_owned(),
            bytes,
            owner,
        })
    }

    /// Clear the active Wayland clipboard selection.
    pub fn clear_clipboard(&self) -> Result<(), ClipboardError> {
        self.submit(DaemonCommand::ClearClipboard)
    }

    fn submit(&self, command: DaemonCommand) -> Result<(), ClipboardError> {
        if self.stop.load(Ordering::Acquire) {
            return Err(ClipboardError::ChannelClosed);
        }
        self.cmd_tx.try_send(command).map_err(|err| match err {
            TrySendError::Disconnected(_) => ClipboardError::ChannelClosed,
            TrySendError::Full(_) => ClipboardError::Io(io::Error::new(
                io::ErrorKind::WouldBlock,
                "clipboard queue is full",
            )),
        })?;
        self.poke_wakeup();
        Ok(())
    }

    /// Never block daemon teardown indefinitely on a stalled Wayland peer.
    pub fn shutdown(&mut self) {
        let Some(handle) = self.join_handle.take() else {
            return;
        };
        self.stop.store(true, Ordering::Release);
        self.poke_wakeup();
        let exited = self
            .exited
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if matches!(
            exited.recv_timeout(EXIT_LIMIT),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        ) {
            let _ = handle.join();
        } else {
            tracing::warn!("clipboard thread is still winding down");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturated_worker_is_nonblocking_and_stop_bypasses_the_queue() {
        let (read, write) = create_nonblocking_pipe().unwrap();
        let (cmd_tx, cmd_rx) = std_mpsc::sync_channel(PENDING_COMMANDS);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let (life, exited) = std_mpsc::sync_channel(0);
        let join_handle = thread::spawn(move || {
            let _life = life;
            let _read = read;
            let _pending = cmd_rx;
            let start = Instant::now();
            while !worker_stop.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(1));
            }
        });
        let mut handle = ClipboardDaemonHandle {
            cmd_tx,
            stop,
            exited: Mutex::new(exited),
            wakeup_write: write,
            protocol: DataControlProtocol::ExtV1,
            join_handle: Some(join_handle),
        };
        let receipt = handle
            .set_tracked("text/plain".into(), b"test".to_vec())
            .unwrap();
        for _ in 1..PENDING_COMMANDS {
            handle.clear_clipboard().unwrap();
        }
        assert!(
            matches!(handle.clear_clipboard(), Err(ClipboardError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock)
        );
        handle.shutdown();
        assert!(!receipt.wait_for_confirmation(Duration::ZERO));
        assert!(matches!(
            handle.clear_clipboard(),
            Err(ClipboardError::ChannelClosed)
        ));
    }
}
