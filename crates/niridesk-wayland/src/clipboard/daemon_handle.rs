//! Async-friendly background thread handle (`ClipboardDaemonHandle`) for Wayland clipboard I/O.
//!
//! - **What this file owns**: `DaemonCommand`, `ClipboardDaemonHandle`, its `poll()` wakeup loop,
//!   `set_clipboard`, `clear_clipboard`, `shutdown`, and `Drop`.
//! - **Safety invariants**: Preserves `// SAFETY:` proofs on `libc::poll`, wakeup `libc::read`, and
//!   wakeup `libc::write`; avoids spin loops when `prepare_read()` repeatedly observes pending data.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::mpsc::{self as std_mpsc, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::engine::ClipboardEngine;
use super::pipe_io::create_nonblocking_pipe;
use super::protocol_mime::{
    ClipboardError, ClipboardEvent, DataControlProtocol, MAX_CLIPBOARD_BYTES, is_safe_mime_type,
};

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
            .name("niridesk-wl-clipboard".to_string())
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
        let mime = mime.into();
        if !mime.trim().is_empty() && !is_safe_mime_type(mime.trim()) {
            return Err(ClipboardError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid clipboard MIME type",
            )));
        }
        self.cmd_tx
            .send(DaemonCommand::SetClipboard { mime, bytes })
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
