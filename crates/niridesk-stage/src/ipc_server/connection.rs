//! Non-blocking per-client NDJSON framing buffer with per-tick flood caps and shrink-back.
//!
//! - **What this file owns**: `ClientConn`, bounded `read_requests_bounded`, `flush_nonblocking`,
//!   `serialize_response`, and `trim_ascii_whitespace`.
//! - **DoS & memory invariants**: Caps outbound queues (`256 KiB`), per-tick bytes read (`128 KiB`),
//!   and per-tick decoded requests (`64`) so a flooding local client cannot starve the single
//!   EGL/Wayland render loop; shrinks oversized buffers back after draining.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;

use niridesk_protocol::stage::{MAX_STAGE_IPC_LINE_BYTES, StageRequest, StageResponse};

/// Hard cap on queued outbound bytes per client before disconnecting a stalled reader.
pub(super) const MAX_WRITE_BUF_BYTES: usize = 256 * 1024;

/// Hard cap on raw bytes drained from one client inside a single `libc::poll()` tick.
pub(super) const MAX_READ_BYTES_PER_CLIENT_TICK: usize = 128 * 1024;

/// Hard cap on decoded requests popped from one client inside a single `libc::poll()` tick.
pub(super) const MAX_REQUESTS_PER_CLIENT_TICK: usize = 64;

pub(super) struct ClientConn {
    pub(super) id: usize,
    pub(super) stream: UnixStream,
    read_buf: Vec<u8>,
    pub(super) write_buf: VecDeque<u8>,
    pub(super) subscribed: bool,
    discarding_oversized: bool,
    pending_line_tail: Vec<u8>,
    read_eof: bool,
}

impl ClientConn {
    pub(super) fn new(id: usize, stream: UnixStream) -> Self {
        Self {
            id,
            stream,
            read_buf: Vec::with_capacity(512),
            write_buf: VecDeque::new(),
            subscribed: false,
            discarding_oversized: false,
            pending_line_tail: Vec::new(),
            read_eof: false,
        }
    }

    pub(super) fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub(super) fn has_buffered_input(&self) -> bool {
        !self.pending_line_tail.is_empty()
    }

    pub(super) fn wants_pollin(&self) -> bool {
        !self.read_eof
    }

    pub(super) fn queue_bytes(&mut self, bytes: &[u8]) -> bool {
        if self.write_buf.len().saturating_add(bytes.len()) > MAX_WRITE_BUF_BYTES {
            return false;
        }
        self.write_buf.extend(bytes.iter().copied());
        true
    }

    pub(super) fn flush_nonblocking(&mut self) -> io::Result<bool> {
        let mut scratch = [0u8; 4096];
        while !self.write_buf.is_empty() {
            let mut n = 0usize;
            for &b in self.write_buf.iter().take(scratch.len()) {
                scratch[n] = b;
                n += 1;
            }
            match self.stream.write(&scratch[..n]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "client closed IPC socket during write",
                    ));
                }
                Ok(written) => {
                    self.write_buf.drain(..written);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if self.write_buf.is_empty() && self.write_buf.capacity() > 4096 {
            self.write_buf.shrink_to(1024);
        }
        Ok(self.write_buf.is_empty())
    }

    /// Read available NDJSON requests bounded by per-tick byte & count caps.
    /// Returns `true` if the client reached EOF or hit a fatal error and should be dropped.
    pub(super) fn read_requests_bounded(&mut self, out: &mut Vec<(usize, StageRequest)>) -> bool {
        let mut decoded_this_tick = 0usize;
        let mut bytes_read_this_tick = 0usize;

        // First drain any leftover bytes saved from hitting the per-tick request cap last cycle.
        if !self.pending_line_tail.is_empty() {
            let pending = std::mem::take(&mut self.pending_line_tail);
            if self.consume_chunk(&pending, out, &mut decoded_this_tick) {
                return true;
            }
        }

        if self.read_eof {
            return decoded_this_tick == 0 && self.write_buf.is_empty();
        }

        let mut buf = [0u8; 4096];
        while decoded_this_tick < MAX_REQUESTS_PER_CLIENT_TICK
            && bytes_read_this_tick < MAX_READ_BYTES_PER_CLIENT_TICK
        {
            let remaining = MAX_READ_BYTES_PER_CLIENT_TICK - bytes_read_this_tick;
            let want = buf.len().min(remaining);
            match self.stream.read(&mut buf[..want]) {
                Ok(0) => {
                    self.read_eof = true;
                    if decoded_this_tick > 0 || !self.write_buf.is_empty() {
                        // Keep half-closed client alive until decoded requests' responses flush.
                        break;
                    }
                    return true;
                }
                Ok(n) => {
                    bytes_read_this_tick += n;
                    if self.consume_chunk(&buf[..n], out, &mut decoded_this_tick) {
                        return true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return true,
            }
        }
        false
    }

    /// Process a chunk of incoming bytes; returns `true` if client must be disconnected.
    fn consume_chunk(
        &mut self,
        chunk: &[u8],
        out: &mut Vec<(usize, StageRequest)>,
        decoded_this_tick: &mut usize,
    ) -> bool {
        let mut slice = chunk;
        while !slice.is_empty() {
            if *decoded_this_tick >= MAX_REQUESTS_PER_CLIENT_TICK {
                self.pending_line_tail.extend_from_slice(slice);
                return false;
            }
            if self.discarding_oversized {
                if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
                    self.discarding_oversized = false;
                    slice = &slice[nl + 1..];
                } else {
                    break;
                }
            } else if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
                let part = &slice[..nl];
                slice = &slice[nl + 1..];
                if self.read_buf.len().saturating_add(part.len()) > MAX_STAGE_IPC_LINE_BYTES {
                    self.read_buf.clear();
                    self.read_buf.shrink_to(512);
                    let err = serialize_response(&StageResponse::Error {
                        message: format!("IPC line exceeded {MAX_STAGE_IPC_LINE_BYTES} bytes"),
                    });
                    if !self.queue_bytes(err.as_bytes()) {
                        return true;
                    }
                    continue;
                }
                self.read_buf.extend_from_slice(part);
                let raw_line = std::mem::take(&mut self.read_buf);
                let trimmed = trim_ascii_whitespace(&raw_line);
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_slice::<StageRequest>(trimmed) {
                    Ok(req) => {
                        out.push((self.id, req));
                        *decoded_this_tick += 1;
                    }
                    Err(err) => {
                        let msg = serialize_response(&StageResponse::Error {
                            message: format!("invalid JSON request: {err}"),
                        });
                        if !self.queue_bytes(msg.as_bytes()) {
                            return true;
                        }
                    }
                }
            } else {
                if self.read_buf.len().saturating_add(slice.len()) > MAX_STAGE_IPC_LINE_BYTES {
                    self.read_buf.clear();
                    self.read_buf.shrink_to(512);
                    self.discarding_oversized = true;
                    let err = serialize_response(&StageResponse::Error {
                        message: format!("IPC line exceeded {MAX_STAGE_IPC_LINE_BYTES} bytes"),
                    });
                    if !self.queue_bytes(err.as_bytes()) {
                        return true;
                    }
                } else {
                    self.read_buf.extend_from_slice(slice);
                }
                break;
            }
        }
        false
    }
}

pub(super) fn serialize_response(response: &StageResponse) -> String {
    let mut line = serde_json::to_string(response)
        .unwrap_or_else(|_| r#"{"type":"error","message":"serialization failed"}"#.to_string());
    line.push('\n');
    line
}

fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &bytes[start..end]
}
