//! Native Wayland clipboard daemon & publisher engine (`ext-data-control-v1` with automatic
//! fallback to `zwlr-data-control-v1`), completely replacing `wl-paste --watch`, `cliphist`,
//! `wl-copy`, and `wl-clip-persist`.
//!
//! Component boundaries:
//! - `protocol_mime`: limits, protocol/event/error types, secret detection, and MIME selection.
//! - `pipe_io`: `O_CLOEXEC | O_NONBLOCK` pipe primitives, bounded read/write, and async sender pool.
//! - `engine`: `ClipboardWaylandState`, echo-token/receive caps, and `ClipboardEngine`.
//! - `publication`: match the current selection echo, revoke old publication receipts.
//! - `daemon_handle`: dedicated `poll()` background thread and `ClipboardDaemonHandle`.
//! - `dispatch`: `wayland_client::Dispatch` impls for registry, `ext`, and `zwlr` data control.
//! - `tests`: unit tests migrated verbatim from the former `clipboard.rs` monolith.
//!
//! - **Backward compatibility**: Re-exports every previously public symbol from `clipboard::*`.

mod daemon_handle;
mod dispatch;
mod engine;
mod pipe_io;
mod protocol_mime;
mod publication;
#[cfg(test)]
mod tests;

pub use daemon_handle::ClipboardDaemonHandle;
pub use publication::SelectionReceipt;
pub use engine::ClipboardEngine;
pub use pipe_io::{BoundedReadOutcome, create_nonblocking_pipe, read_nonblocking_pipe_bounded};
pub use protocol_mime::{
    CONCEALED_HINT_MIME, ClipboardContentKind, ClipboardError, ClipboardEvent,
    DataControlProtocol, IMAGE_MIME_PRIORITY, MAX_CLIPBOARD_BYTES, PASSWORD_MANAGER_HINT_MIME,
    TEXT_MIME_PRIORITY, expand_published_mimes, is_secret_selection, select_preferred_mime,
};
