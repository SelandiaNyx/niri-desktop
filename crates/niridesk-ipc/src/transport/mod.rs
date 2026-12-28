//! Asynchronous Tokio Unix-domain socket client and multi-client server transport.
//!
//! Thin facade organizing client RPC/event streaming (`client`), safe owner-only socket binding
//! (`listener`), and bounded multi-client server lifecycle/shutdown (`server`).
//! Does NOT own frame serialization (`framing.rs`) or RPC message enums (`protocol.rs`).
//! Safety invariants: creates sockets with `0o600` permissions inside `0o700` dirs, refuses to
//! overwrite non-socket files or active daemons, caps concurrency (`128`), and checks `(dev, ino)`
//! on unlink.

mod client;
mod listener;
mod server;

#[cfg(test)]
mod tests;

pub use client::{IpcClient, IpcEventStream};
pub use listener::{PrivateListener, bind_unix_listener};
pub use server::{IpcServerHandle, spawn_ipc_server, spawn_ipc_server_with_shutdown};

#[cfg(test)]
pub(crate) use server::spawn_ipc_server_loop_with_limits;
