//! Non-blocking self-pipe POSIX signal handler and multi-FD `libc::poll()` event loop wait
//! for `niridesk-stage` (zero `tokio` runtime threads, zero GTK).
//!
//! ## Safety & Invariants
//! - `handle_shutdown_signal` executes solely atomic stores and async-signal-safe `write(2)`.
//! - `SignalPipe` owns both pipe FDs exclusively and closes them exactly once on `Drop`.
//! - Every FD placed in `pollfd` outlives the `libc::poll()` call.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use wayland_client::backend::WaylandError;
use wayland_client::{Connection, EventQueue};

use crate::ipc_server::StageIpcServer;

use super::dispatch::StageWaylandState;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static SIGNAL_PIPE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

pub(super) fn shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::Acquire)
}

pub(super) struct SignalPipe {
    read_fd: RawFd,
    write_fd: RawFd,
}

impl SignalPipe {
    fn create() -> Result<Self, String> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element stack array; `O_NONBLOCK | O_CLOEXEC` prevents leaks
        // and blocking inside signal handler or poll drain.
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            return Err(format!(
                "pipe2 for signal self-pipe failed: {}",
                io::Error::last_os_error()
            ));
        }
        SIGNAL_PIPE_WRITE_FD.store(fds[1], Ordering::Release);
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
        })
    }

    pub(super) fn read_fd(&self) -> RawFd {
        self.read_fd
    }

    pub(super) fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            // SAFETY: `self.read_fd` is a valid non-blocking pipe read end owned by `self`.
            let n = unsafe { libc::read(self.read_fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Drop for SignalPipe {
    fn drop(&mut self) {
        SIGNAL_PIPE_WRITE_FD.store(-1, Ordering::Release);
        // SAFETY: `read_fd` and `write_fd` are owned exclusively by `self` and closed once.
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    let fd = SIGNAL_PIPE_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte = 1u8;
        // SAFETY: `write(2)` is async-signal-safe; ignoring short/EAGAIN result on full pipe.
        unsafe {
            let _ = libc::write(fd, (&raw const byte).cast(), 1);
        }
    }
}

pub(super) fn install_shutdown_handlers() -> Result<SignalPipe, String> {
    SHUTDOWN_REQUESTED.store(false, Ordering::Release);
    let pipe = SignalPipe::create()?;
    // SAFETY: `handle_shutdown_signal` only performs atomic operations and async-signal-safe `write`.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_shutdown_signal as *const () as usize;
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
    Ok(pipe)
}

pub(super) fn poll_daemon_once(
    conn: &Connection,
    eq: &mut EventQueue<StageWaylandState>,
    state: &mut StageWaylandState,
    signal_pipe: &SignalPipe,
    ipc_server: &mut StageIpcServer,
    audio: Option<BorrowedFd<'_>>,
    timeout_ms: i32,
) -> Result<(), String> {
    conn.flush()
        .map_err(|err| format!("wayland flush failed: {err}"))?;
    ipc_server.flush_pending_writes();

    let Some(guard) = eq.prepare_read() else {
        eq.dispatch_pending(state)
            .map_err(|err| format!("wayland dispatch failed: {err}"))?;
        ipc_server.accept_pending();
        return Ok(());
    };

    let client_fds = ipc_server.client_poll_fds();
    let mut pfds = Vec::with_capacity(4 + client_fds.len());
    pfds.push(libc::pollfd {
        fd: guard.connection_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    pfds.push(libc::pollfd {
        fd: signal_pipe.read_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    pfds.push(libc::pollfd {
        fd: ipc_server.listener_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    // PipeWire publishes samples before signaling. Dispatch consumes the
    // ring next iteration and re-arms the counter just before sleeping.
    if let Some(fd) = audio {
        pfds.push(libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
    }
    for &(cfd, events) in &client_fds {
        pfds.push(libc::pollfd {
            fd: cfd,
            events,
            revents: 0,
        });
    }

    // SAFETY: Every FD in `pfds` is valid for the duration of this call (`guard`, `signal_pipe`,
    // `audio` and `ipc_server` all outlive `libc::poll`).
    let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(format!("stage poll failed: {err}"));
        }
    }
    if rc > 0 && (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("wayland read failed: {e}")),
        }
    } else {
        drop(guard);
    }

    if rc > 0 && (pfds[1].revents & libc::POLLIN) != 0 {
        signal_pipe.drain();
    }
    if rc > 0 && (pfds[2].revents & libc::POLLIN) != 0 {
        ipc_server.accept_pending();
    }
    if rc > 0 {
        ipc_server.flush_pending_writes();
    }

    eq.dispatch_pending(state)
        .map_err(|err| format!("wayland dispatch failed: {err}"))?;
    Ok(())
}
