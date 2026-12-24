//! Full `greetd` IPC client over `$GREETD_SOCK` (4-byte native-endian `u32` length prefix +
//! UTF-8 JSON per the official `greetd_ipc` specification), plus an interactive PAM conversation
//! driver and an in-process mock `greetd` Unix socket server for automated verification.
//!
//! ## Module Map
//! - `wire`: Wire schema, errors, `ZeroizeGreetdRequest`, and `1024B` pre-allocated JSON codec.
//! - `client_flow`: `GreetdClient` and RAII `ZeroizeSliceGuard`-protected PAM login loop.
//! - `mock_server`: Symlink-refusing `0o600` in-process Unix-socket mock `greetd` server.

mod client_flow;
mod mock_server;
mod wire;

#[cfg(test)]
mod tests;

pub use client_flow::{
    AuthFlowOutcome, GreetdClient, cancel_active_session, drive_challenge_response,
    drive_initial_login,
};
pub use mock_server::{MockGreetdConfig, MockGreetdServer, MockGreetdTranscript};
pub use wire::{
    AuthMessageType, ErrorType, GREETD_SOCK_ENV, GreetdIpcError, GreetdRequest, GreetdResponse,
    MAX_FRAME_BYTES, MAX_PAM_ROUNDS, read_wire_message, write_wire_message,
};
