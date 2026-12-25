//! Niri IPC `EventStream` parser and in-memory `NiriLiveState` tracker.
//!
//! Splits the `niri-ipc 26.4.0` event contract across cohesive submodules:
//! - `events`: `NiriEvent` enum (including the 3 screencast events and `Unknown(Value)` fallback).
//! - `parser`: Forward-compatible newline-delimited JSON decoder (`parse_niri_event`).
//! - `state`: Incremental `NiriLiveState` reducer and `WorkspaceColumnPips` query helper.
//!
//! Primary-key invariant: `EventStream::CastStopped` and `NiriLiveState::casts` are keyed by
//! `stream_id`, whereas `Action::StopCast` requires `session_id` (see `stoppable_session_ids`).
//! Does NOT own Unix socket transport or reconnect backoff (`socket_rpc.rs`), data models
//! (`models.rs`), or KDL persistence (`kdl_snapshot.rs`).

mod events;
mod parser;
mod state;

#[cfg(test)]
mod tests;

pub use events::NiriEvent;
pub use parser::parse_niri_event;
pub use state::{NiriLiveState, WorkspaceColumnPips};
