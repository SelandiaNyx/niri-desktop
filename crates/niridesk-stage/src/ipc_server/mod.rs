//! Pure non-blocking Unix-domain NDJSON IPC server for `niridesk-stage`.
//!
//! # Responsibilities
//! - Thin facade uniting `socket_bind` (owner-verified `0600` atomic binding & inode-checked drop),
//!   `connection` (per-tick flood-bounded NDJSON reader/writer with buffer shrink-back), and
//!   `server` (`StageIpcServer` polled inside `libc::poll()` with zero `tokio` threads).
//!
//! # Non-Responsibilities
//! - Does NOT spawn background threads, initialize `tokio`, or execute Wayland/EGL commands.
//! - Does NOT fall back to `/tmp` (callers supply an explicit path or
//!   `niridesk_fs::sockets::resolve_default_stage_socket_path()`).

mod connection;
mod server;
mod socket_bind;

#[cfg(test)]
mod tests;

pub use server::{MAX_CLIENTS, StageIpcServer};
