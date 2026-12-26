//! Non-blocking POSIX pipe helpers and bounded async sender pool for clipboard transfers.
//!
//! - **What this file owns**: `create_nonblocking_pipe`, `BoundedReadOutcome`,
//!   `read_nonblocking_pipe_bounded`, `write_nonblocking_pipe_all`, and the bounded
//!   `spawn_async_pipe_sender` worker slot pool (`MAX_CONCURRENT_PIPE_SENDERS = 8`).
//! - **Safety invariants**: Every `unsafe` libc call (`pipe2`, `read`, `write`, `fcntl`, `poll`)
//!   carries an explicit `// SAFETY:` proof and enforces `O_CLOEXEC | O_NONBLOCK` + byte/time caps.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::engine::PublishedSelection;
use super::protocol_mime::{
    MAX_CONCURRENT_PIPE_SENDERS, PIPE_WRITE_TIMEOUT, is_safe_mime_type, normalize_mime_for_match,
};

static ACTIVE_PIPE_SENDERS: AtomicUsize = AtomicUsize::new(0);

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

fn ensure_nonblocking(raw: RawFd) -> io::Result<()> {
    // SAFETY: `raw` is a valid open file descriptor owned by the caller's `OwnedFd`.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if (flags & libc::O_NONBLOCK) == 0 {
        // SAFETY: `raw` is a valid open file descriptor and `flags` came from `F_GETFL`.
        if unsafe { libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Read all bytes from a non-blocking pipe up to `max_bytes` within `timeout`.
pub fn read_nonblocking_pipe_bounded(
    read_fd: OwnedFd,
    max_bytes: usize,
    timeout: Duration,
) -> io::Result<BoundedReadOutcome> {
    ensure_nonblocking(read_fd.as_raw_fd())?;
    let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard pipe read timeout overflow",
        )
    })?;
    let mut out = Vec::with_capacity(max_bytes.min(4096));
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
            if out
                .len()
                .checked_add(chunk_len)
                .is_none_or(|total| total > max_bytes)
            {
                return Ok(BoundedReadOutcome::Oversize);
            }
            out.try_reserve(chunk_len).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::OutOfMemory,
                    "clipboard payload allocation failed",
                )
            })?;
            out.extend_from_slice(&scratch[..chunk_len]);
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out draining Wayland clipboard pipe",
                ));
            }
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
pub(super) fn write_nonblocking_pipe_all(
    fd: OwnedFd,
    payload: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    let raw = fd.as_raw_fd();
    // Ensure O_NONBLOCK is set on compositor-supplied send FD so a stalled client cannot block us.
    ensure_nonblocking(raw)?;

    let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard pipe write timeout overflow",
        )
    })?;
    let mut written = 0_usize;

    while written < payload.len() {
        let slice = &payload[written..];
        // SAFETY: `raw` is valid and `slice` points to initialized memory.
        let n = unsafe { libc::write(raw, slice.as_ptr().cast::<libc::c_void>(), slice.len()) };
        if n > 0 {
            written = written.saturating_add(n as usize);
            if written < payload.len() && Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out writing clipboard selection to client",
                ));
            }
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

pub(super) fn spawn_async_pipe_sender(fd: OwnedFd, mime_type: String, pub_sel: PublishedSelection) {
    if !is_safe_mime_type(&mime_type) {
        return;
    }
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
        .name("niridesk-clip-send".to_string())
        .spawn(move || {
            let _slot = slot;
            let _ = write_nonblocking_pipe_all(fd, &bytes, PIPE_WRITE_TIMEOUT);
        })
        .is_err()
    {
        // `slot` drops cleanly here if spawn fails.
    }
}
