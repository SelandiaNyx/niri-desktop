//! Non-blocking `StageIpcServer` orchestration polled directly inside `libc::poll()`.
//!
//! - **What this file owns**: `MAX_CLIENTS`, `StageIpcServer`, client accept/prune/broadcast,
//!   and inode-verified cleanup on [`Drop`].
//! - **Explicitly does NOT own**: Socket creation/permission checks (`socket_bind.rs`) or
//!   per-client line framing (`connection.rs`).

use std::io::{self, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use niridesk_ipc::stage::{StageEvent, StageRequest, StageResponse};

use super::connection::{ClientConn, serialize_response};
use super::socket_bind::{bind_private_listener, unlink_if_same_inode};

/// Hard cap on simultaneous connected IPC clients (command + event subscribers).
pub const MAX_CLIENTS: usize = 16;

/// Hard cap on `accept()` calls processed inside a single `libc::poll()` tick.
const MAX_ACCEPTS_PER_TICK: usize = MAX_CLIENTS * 2;

/// Pure non-blocking NDJSON Unix-domain socket server integrated into `libc::poll()`.
pub struct StageIpcServer {
    socket_path: PathBuf,
    bound_inode: Option<(u64, u64)>,
    listener: UnixListener,
    clients: Vec<ClientConn>,
    next_client_id: usize,
}

impl StageIpcServer {
    /// Bind a private owner-only (`0600`) non-blocking Unix stream listener at `socket_path`.
    ///
    /// Refuses symlinks, regular files/directories, foreign-UID sockets, and any socket path
    /// where a live daemon is listening.
    pub fn bind(socket_path: PathBuf) -> Result<Self, String> {
        let (listener, bound_inode) = bind_private_listener(&socket_path)?;
        Ok(Self {
            socket_path,
            bound_inode,
            listener,
            clients: Vec::with_capacity(4),
            next_client_id: 1,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn listener_fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    /// Return `(fd, wants_pollout)` pairs for all currently connected clients.
    pub fn client_fds(&self) -> Vec<(RawFd, bool)> {
        self.clients
            .iter()
            .map(|c| (c.fd(), !c.write_buf.is_empty()))
            .collect()
    }

    /// Return `(fd, events)` pairs for `libc::poll()`, omitting `POLLIN` on half-closed clients
    /// (`read_eof`) so stalled half-closed writers do not busy-spin `poll()`, and setting `POLLOUT`
    /// while outbound bytes remain queued. Clients with neither interest are omitted.
    pub fn client_poll_fds(&self) -> Vec<(RawFd, i16)> {
        self.clients
            .iter()
            .filter_map(|c| {
                let mut events = 0i16;
                if c.wants_pollin() {
                    events |= libc::POLLIN;
                }
                if !c.write_buf.is_empty() {
                    events |= libc::POLLOUT;
                }
                (events != 0).then_some((c.fd(), events))
            })
            .collect()
    }

    /// Accept queued incoming connections (enforcing [`MAX_CLIENTS`], per-tick accept cap, and `O_NONBLOCK`).
    pub fn accept_pending(&mut self) {
        for _ in 0..MAX_ACCEPTS_PER_TICK {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    if self.clients.len() >= MAX_CLIENTS {
                        let mut stream = stream;
                        let err_line = serialize_response(&StageResponse::Error {
                            message: format!("server client limit ({MAX_CLIENTS}) reached"),
                        });
                        let _ = stream.set_nonblocking(true);
                        let _ = stream.write_all(err_line.as_bytes());
                        continue;
                    }
                    if let Err(err) = stream.set_nonblocking(true) {
                        tracing::warn!(%err, "failed to set accepted IPC client non-blocking");
                        continue;
                    }
                    let id = self.next_client_id;
                    self.next_client_id = self.next_client_id.wrapping_add(1).max(1);
                    self.clients.push(ClientConn::new(id, stream));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    tracing::warn!(%e, "IPC listener accept error");
                    break;
                }
            }
        }
    }

    /// Flush queued outbound writes across all clients and drop broken/stalled sockets.
    pub fn flush_pending_writes(&mut self) {
        let mut idx = 0;
        while idx < self.clients.len() {
            match self.clients[idx].flush_nonblocking() {
                Ok(_) => idx += 1,
                Err(_) => {
                    self.clients.swap_remove(idx);
                }
            }
        }
    }

    /// Read available non-blocking NDJSON request lines from connected clients with per-tick
    /// flood bounds so no single client can starve the Wayland/EGL render loop.
    pub fn read_pending_requests(&mut self) -> Vec<(usize, StageRequest)> {
        let mut out = Vec::new();
        let mut drop_ids = Vec::new();

        for client in &mut self.clients {
            if client.read_requests_bounded(&mut out) {
                drop_ids.push(client.id);
            }
        }

        if !drop_ids.is_empty() {
            self.clients.retain(|c| !drop_ids.contains(&c.id));
        }
        self.flush_pending_writes();
        out
    }

    /// Queue a JSON-encoded [`StageResponse`] line to `client_id` and attempt an immediate flush.
    pub fn send_response(&mut self, client_id: usize, response: &StageResponse) {
        let encoded = serialize_response(response);
        let mut disconnect = false;
        if let Some(client) = self.clients.iter_mut().find(|c| c.id == client_id)
            && (!client.queue_bytes(encoded.as_bytes()) || client.flush_nonblocking().is_err())
        {
            disconnect = true;
        }
        if disconnect {
            self.clients.retain(|c| c.id != client_id);
        }
    }

    /// Mark `client_id` as an event subscriber receiving future [`Self::broadcast_event`] messages.
    pub fn mark_subscriber(&mut self, client_id: usize) {
        if let Some(client) = self.clients.iter_mut().find(|c| c.id == client_id) {
            client.subscribed = true;
        }
    }

    /// Broadcast a [`StageEvent`] NDJSON line to all subscribed clients, pruning stalled readers.
    pub fn broadcast_event(&mut self, event: &StageEvent) {
        let Ok(mut line) = serde_json::to_string(event) else {
            return;
        };
        line.push('\n');
        let bytes = line.as_bytes();
        let mut idx = 0;
        while idx < self.clients.len() {
            if !self.clients[idx].subscribed {
                idx += 1;
                continue;
            }
            if !self.clients[idx].queue_bytes(bytes)
                || self.clients[idx].flush_nonblocking().is_err()
            {
                self.clients.swap_remove(idx);
            } else {
                idx += 1;
            }
        }
    }

    /// Returns `true` if any connected client still has buffered outbound bytes waiting on
    /// `POLLOUT` or leftover input bytes deferred by the per-tick request cap.
    pub fn has_pending_writes(&self) -> bool {
        self.clients
            .iter()
            .any(|c| !c.write_buf.is_empty() || c.has_buffered_input())
    }
}

impl Drop for StageIpcServer {
    fn drop(&mut self) {
        unlink_if_same_inode(&self.socket_path, self.bound_inode);
    }
}
