//! `greetd_ipc` JSON wire schema, error types, volatile-zeroizing request guard, and
//! 4-byte native-endian length-prefixed framing codec.
//!
//! ## Safety Invariant
//! Temporary JSON serialization buffers start at `1024` bytes to avoid heap reallocations
//! leaving un-zeroized passphrase prefixes in memory, and are unconditionally volatile-zeroized.

use std::io::{self, Read, Write};
use std::path::PathBuf;

use niridesk_lock::security::volatile_zeroize;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Environment variable set by `greetd` pointing to the per-greeter Unix domain socket.
pub const GREETD_SOCK_ENV: &str = "GREETD_SOCK";

/// Maximum accepted wire payload length (1 MiB) to guard against malformed frames.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Maximum consecutive PAM `auth_message` exchanges in a single authentication round.
pub const MAX_PAM_ROUNDS: usize = 16;

/// Error classification returned by `greetd` in `{"type": "error", ...}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorType {
    /// Authentication failed (wrong password, expired credentials, PAM denial).
    AuthError,
    /// General protocol or session error.
    Error,
}

/// Prompt / notice classification returned by `greetd` in `{"type": "auth_message", ...}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMessageType {
    /// PAM requests visible user input (e.g., username, OTP challenge).
    Visible,
    /// PAM requests masked secret input (e.g., password, PIN).
    Secret,
    /// Informational banner from PAM (acknowledge with `response: None`).
    Info,
    /// Error banner from PAM (acknowledge with `response: None`).
    Error,
}

/// Client-to-daemon `greetd` IPC requests (`greetd_ipc` JSON wire schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdRequest {
    /// Begin a PAM authentication session for `username`.
    CreateSession { username: String },
    /// Reply to an `AuthMessage` (`None` acknowledges `info`/`error` banners).
    PostAuthMessageResponse {
        #[serde(skip_serializing_if = "Option::is_none")]
        response: Option<String>,
    },
    /// Launch the authenticated user's session command and environment.
    StartSession {
        cmd: Vec<String>,
        #[serde(default)]
        env: Vec<String>,
    },
    /// Abort an in-progress authentication session so a clean retry can begin.
    CancelSession,
}

/// Daemon-to-client `greetd` IPC responses (`greetd_ipc` JSON wire schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdResponse {
    /// Request succeeded (authentication complete, session started, or session cancelled).
    Success,
    /// Request failed with structured `error_type` and human-readable `description`.
    Error {
        error_type: ErrorType,
        description: String,
    },
    /// PAM requests user input or displays an info/error message.
    AuthMessage {
        auth_message_type: AuthMessageType,
        auth_message: String,
    },
}

/// Errors returned by the `greetd` IPC transport & framing layer.
#[derive(Debug, Error)]
pub enum GreetdIpcError {
    #[error("environment variable GREETD_SOCK is not set or empty")]
    MissingSocketEnv,

    #[error("failed to connect to greetd socket '{path}': {source}")]
    Connect {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("greetd IPC I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("greetd JSON serialization/deserialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid greetd IPC frame length: {0} bytes")]
    InvalidFrameLength(usize),

    #[error("secret response contained invalid UTF-8")]
    InvalidUtf8Secret,

    #[error("PAM conversation exceeded maximum {MAX_PAM_ROUNDS} consecutive exchanges")]
    TooManyPamRounds,
}

/// Drop guard that volatile-zeroizes any `Option<String>` secret inside `GreetdRequest` on both
/// normal return and panic unwind paths (prevents dangling cleartext passwords in heap memory).
pub(super) struct ZeroizeGreetdRequest(pub(super) GreetdRequest);

impl ZeroizeGreetdRequest {
    pub(super) fn as_request(&self) -> &GreetdRequest {
        &self.0
    }
}

impl Drop for ZeroizeGreetdRequest {
    fn drop(&mut self) {
        if let GreetdRequest::PostAuthMessageResponse {
            response: Some(ref mut s),
        } = self.0
        {
            // SAFETY: Overwriting UTF-8 bytes with 0x00 yields valid NUL UTF-8 bytes before drop.
            unsafe {
                volatile_zeroize(s.as_bytes_mut());
            }
        }
    }
}

/// Serialize `message` as JSON and write a 4-byte native-endian `u32` length prefix followed by
/// the UTF-8 payload, volatile-zeroizing the temporary byte buffer before returning.
pub fn write_wire_message<W: Write, T: Serialize>(
    writer: &mut W,
    message: &T,
) -> Result<(), GreetdIpcError> {
    // Pre-allocate 1024 bytes to avoid `Vec` growth reallocations leaving an un-zeroized copy of
    // a secret passphrase on the heap during JSON serialization.
    let mut payload = Vec::with_capacity(1024);
    if let Err(err) = serde_json::to_writer(&mut payload, message) {
        volatile_zeroize(&mut payload);
        return Err(GreetdIpcError::Json(err));
    }
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        let bad_len = payload.len();
        volatile_zeroize(&mut payload);
        return Err(GreetdIpcError::InvalidFrameLength(bad_len));
    }
    let len_bytes = (payload.len() as u32).to_ne_bytes();
    let res = (|| -> io::Result<()> {
        writer.write_all(&len_bytes)?;
        writer.write_all(&payload)?;
        writer.flush()?;
        Ok(())
    })();
    volatile_zeroize(&mut payload);
    res.map_err(GreetdIpcError::Io)
}

/// Read a 4-byte native-endian `u32` length prefix and deserialize the UTF-8 JSON payload.
pub fn read_wire_message<R: Read, T: DeserializeOwned>(
    reader: &mut R,
) -> Result<T, GreetdIpcError> {
    let mut len_buf = [0_u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_ne_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(GreetdIpcError::InvalidFrameLength(len));
    }
    let mut payload = vec![0_u8; len];
    reader.read_exact(&mut payload)?;
    let parsed = serde_json::from_slice(&payload);
    volatile_zeroize(&mut payload);
    parsed.map_err(GreetdIpcError::Json)
}
