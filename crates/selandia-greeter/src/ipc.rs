//! Full `greetd` IPC client over `$GREETD_SOCK` (4-byte native-endian `u32` length prefix +
//! UTF-8 JSON per the official `greetd_ipc` specification), plus an interactive PAM conversation
//! driver and an in-process mock `greetd` Unix socket server for automated verification.

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use selandia_lock::security::volatile_zeroize;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Environment variable set by `greetd` pointing to the per-greeter Unix domain socket.
pub const GREETD_SOCK_ENV: &str = "GREETD_SOCK";

/// Maximum accepted wire payload length (1 MiB) to guard against malformed frames.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Maximum consecutive PAM `auth_message` exchanges in a single authentication round.
pub const MAX_PAM_ROUNDS: usize = 16;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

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
struct ZeroizeGreetdRequest(GreetdRequest);

impl ZeroizeGreetdRequest {
    fn as_request(&self) -> &GreetdRequest {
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
    // Pre-allocate to avoid `Vec` growth reallocations leaving an un-zeroized copy of a secret
    // password on the heap during JSON serialization.
    let mut payload = Vec::with_capacity(256);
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

/// Synchronous Unix domain socket client speaking the official `greetd_ipc` protocol.
pub struct GreetdClient {
    stream: UnixStream,
}

impl GreetdClient {
    /// Resolve `$GREETD_SOCK` from the process environment.
    pub fn socket_path_from_env() -> Result<PathBuf, GreetdIpcError> {
        match env::var_os(GREETD_SOCK_ENV) {
            Some(val) if !val.is_empty() => Ok(PathBuf::from(val)),
            _ => Err(GreetdIpcError::MissingSocketEnv),
        }
    }

    /// Connect to the daemon socket named by `$GREETD_SOCK`.
    pub fn connect_from_env() -> Result<Self, GreetdIpcError> {
        let path = Self::socket_path_from_env()?;
        Self::connect(path)
    }

    /// Connect to an explicit `greetd` Unix domain socket path.
    pub fn connect(path: impl AsRef<Path>) -> Result<Self, GreetdIpcError> {
        let sock_path = path.as_ref();
        let stream = UnixStream::connect(sock_path).map_err(|source| GreetdIpcError::Connect {
            path: sock_path.to_path_buf(),
            source,
        })?;
        let _ = stream.set_read_timeout(Some(DEFAULT_READ_TIMEOUT));
        let _ = stream.set_write_timeout(Some(DEFAULT_WRITE_TIMEOUT));
        Ok(Self { stream })
    }

    /// Wrap an already-connected `UnixStream` (useful for unit tests using `UnixStream::pair`).
    pub fn from_stream(stream: UnixStream) -> Self {
        Self { stream }
    }

    /// Send one `GreetdRequest` and read the matching `GreetdResponse`.
    pub fn roundtrip(&mut self, request: &GreetdRequest) -> Result<GreetdResponse, GreetdIpcError> {
        write_wire_message(&mut self.stream, request)?;
        read_wire_message(&mut self.stream)
    }

    /// Start a PAM authentication session for `username`.
    pub fn create_session(&mut self, username: &str) -> Result<GreetdResponse, GreetdIpcError> {
        self.roundtrip(&GreetdRequest::CreateSession {
            username: username.to_string(),
        })
    }

    /// Send a non-secret or acknowledgement `post_auth_message_response`.
    pub fn post_auth_message_response(
        &mut self,
        response: Option<&str>,
    ) -> Result<GreetdResponse, GreetdIpcError> {
        let req = ZeroizeGreetdRequest(GreetdRequest::PostAuthMessageResponse {
            response: response.map(ToOwned::to_owned),
        });
        self.roundtrip(req.as_request())
    }

    /// Send a secret byte buffer in `post_auth_message_response`, unconditionally volatile-zeroizing
    /// both `secret` and the temporary UTF-8 string/wire payload on every exit path (including unwind).
    pub fn post_secret_response(
        &mut self,
        secret: &mut [u8],
    ) -> Result<GreetdResponse, GreetdIpcError> {
        let Ok(text) = std::str::from_utf8(secret) else {
            volatile_zeroize(secret);
            return Err(GreetdIpcError::InvalidUtf8Secret);
        };
        let mut owned = String::with_capacity(text.len());
        owned.push_str(text);
        volatile_zeroize(secret);

        let req = ZeroizeGreetdRequest(GreetdRequest::PostAuthMessageResponse {
            response: Some(owned),
        });
        self.roundtrip(req.as_request())
    }

    /// Request `greetd` to start the authenticated session with `cmd` and `env`.
    pub fn start_session(
        &mut self,
        cmd: Vec<String>,
        env: Vec<String>,
    ) -> Result<GreetdResponse, GreetdIpcError> {
        self.roundtrip(&GreetdRequest::StartSession { cmd, env })
    }

    /// Cancel an active or failed `greetd` session cleanly.
    pub fn cancel_session(&mut self) -> Result<GreetdResponse, GreetdIpcError> {
        self.roundtrip(&GreetdRequest::CancelSession)
    }
}

/// High-level outcome of driving a `greetd` PAM authentication exchange.
pub enum AuthFlowOutcome {
    /// Authentication succeeded and `start_session` returned `Success`.
    SessionStarted,
    /// PAM requires interactive follow-up input (`Visible` or additional `Secret` prompt).
    NeedsPrompt {
        client: GreetdClient,
        prompt_type: AuthMessageType,
        prompt: String,
        banner: Option<String>,
    },
    /// Authentication or session startup failed (and `cancel_session` was issued best-effort).
    Failed {
        error_type: ErrorType,
        description: String,
    },
}

/// Connect to `sock_path`, run `create_session(username)`, automatically answer an initial
/// `Secret` prompt with `initial_password` (and auto-acknowledge any `Info`/`Error` banners),
/// and call `start_session(cmd, env)` immediately upon PAM `Success`.
///
/// Always volatile-zeroizes `initial_password` regardless of success or error path.
pub fn drive_initial_login(
    sock_path: &Path,
    username: &str,
    initial_password: &mut [u8],
    cmd: Vec<String>,
    env: Vec<String>,
) -> Result<AuthFlowOutcome, GreetdIpcError> {
    let mut client = match GreetdClient::connect(sock_path) {
        Ok(c) => c,
        Err(err) => {
            volatile_zeroize(initial_password);
            return Err(err);
        }
    };

    let first_resp = match client.create_session(username) {
        Ok(r) => r,
        Err(err) => {
            volatile_zeroize(initial_password);
            return Err(err);
        }
    };

    drive_pam_loop(client, first_resp, Some(initial_password), cmd, env)
}

/// Continue an active multi-step PAM challenge on an existing `GreetdClient` connection.
///
/// Always volatile-zeroizes `response` regardless of success or error path.
pub fn drive_challenge_response(
    mut client: GreetdClient,
    response: &mut [u8],
    cmd: Vec<String>,
    env: Vec<String>,
) -> Result<AuthFlowOutcome, GreetdIpcError> {
    let resp = client.post_secret_response(response)?;
    drive_pam_loop(client, resp, None, cmd, env)
}

/// Best-effort `cancel_session` on an active `GreetdClient` before dropping it.
pub fn cancel_active_session(mut client: GreetdClient) {
    let _ = client.cancel_session();
}

fn drive_pam_loop(
    mut client: GreetdClient,
    mut current: GreetdResponse,
    mut pending_initial_secret: Option<&mut [u8]>,
    cmd: Vec<String>,
    env: Vec<String>,
) -> Result<AuthFlowOutcome, GreetdIpcError> {
    let mut latest_banner: Option<String> = None;

    for _ in 0..MAX_PAM_ROUNDS {
        match current {
            GreetdResponse::Success => {
                if let Some(secret) = pending_initial_secret.take() {
                    volatile_zeroize(secret);
                }
                match client.start_session(cmd, env)? {
                    GreetdResponse::Success => return Ok(AuthFlowOutcome::SessionStarted),
                    GreetdResponse::Error {
                        error_type,
                        description,
                    } => {
                        let _ = client.cancel_session();
                        return Ok(AuthFlowOutcome::Failed {
                            error_type,
                            description,
                        });
                    }
                    GreetdResponse::AuthMessage { auth_message, .. } => {
                        let _ = client.cancel_session();
                        return Ok(AuthFlowOutcome::Failed {
                            error_type: ErrorType::Error,
                            description: format!(
                                "unexpected auth_message during start_session: {auth_message}"
                            ),
                        });
                    }
                }
            }
            GreetdResponse::Error {
                error_type,
                description,
            } => {
                if let Some(secret) = pending_initial_secret.take() {
                    volatile_zeroize(secret);
                }
                let _ = client.cancel_session();
                return Ok(AuthFlowOutcome::Failed {
                    error_type,
                    description,
                });
            }
            GreetdResponse::AuthMessage {
                auth_message_type,
                auth_message,
            } => match auth_message_type {
                AuthMessageType::Info | AuthMessageType::Error => {
                    if !auth_message.trim().is_empty() {
                        latest_banner = Some(auth_message);
                    }
                    current = match client.post_auth_message_response(None) {
                        Ok(r) => r,
                        Err(err) => {
                            if let Some(secret) = pending_initial_secret.take() {
                                volatile_zeroize(secret);
                            }
                            return Err(err);
                        }
                    };
                }
                AuthMessageType::Secret => {
                    if let Some(secret) = pending_initial_secret.take() {
                        current = client.post_secret_response(secret)?;
                    } else {
                        return Ok(AuthFlowOutcome::NeedsPrompt {
                            client,
                            prompt_type: AuthMessageType::Secret,
                            prompt: auth_message,
                            banner: latest_banner,
                        });
                    }
                }
                AuthMessageType::Visible => {
                    if let Some(secret) = pending_initial_secret.take() {
                        volatile_zeroize(secret);
                    }
                    return Ok(AuthFlowOutcome::NeedsPrompt {
                        client,
                        prompt_type: AuthMessageType::Visible,
                        prompt: auth_message,
                        banner: latest_banner,
                    });
                }
            },
        }
    }

    if let Some(secret) = pending_initial_secret.take() {
        volatile_zeroize(secret);
    }
    let _ = client.cancel_session();
    Err(GreetdIpcError::TooManyPamRounds)
}

/// Configuration for the in-process real Unix socket mock `greetd` server used by unit tests
/// and `--self-test`.
#[derive(Debug, Clone)]
pub struct MockGreetdConfig {
    pub expected_username: String,
    pub expected_password: String,
    /// Optional PAM `Info` banner emitted before the password prompt.
    pub info_banner: Option<String>,
    /// Optional second-factor `Visible` prompt emitted after password verification.
    pub expected_otp: Option<String>,
}

/// Recorded transcript of requests handled by [`MockGreetdServer`].
#[derive(Debug, Default, Clone)]
pub struct MockGreetdTranscript {
    pub requests: Vec<GreetdRequest>,
    pub started_cmd: Option<Vec<String>>,
    pub started_env: Option<Vec<String>>,
    pub cancelled_count: usize,
    pub auth_errors_returned: usize,
}

/// Real Unix domain socket `greetd` server speaking exact 4-byte native-endian `u32` + JSON
/// wire framing for end-to-end integration tests and `--self-test`.
pub struct MockGreetdServer {
    sock_path: PathBuf,
    stop: Arc<AtomicBool>,
    transcript: Arc<Mutex<MockGreetdTranscript>>,
    handle: Option<JoinHandle<()>>,
}

impl MockGreetdServer {
    /// Bind a fresh Unix socket at `sock_path` and spawn the mock `greetd` acceptor thread.
    pub fn spawn(sock_path: PathBuf, config: MockGreetdConfig) -> io::Result<Self> {
        if sock_path.exists() {
            let _ = fs::remove_file(&sock_path);
        }
        if let Some(parent) = sock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(&sock_path)?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let transcript = Arc::new(Mutex::new(MockGreetdTranscript::default()));

        let stop_bg = Arc::clone(&stop);
        let transcript_bg = Arc::clone(&transcript);
        let handle = thread::Builder::new()
            .name("mock-greetd".to_string())
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            handle_mock_connection(&mut stream, &config, &transcript_bg);
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            sock_path,
            stop,
            transcript,
            handle: Some(handle),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.sock_path
    }

    pub fn transcript(&self) -> MockGreetdTranscript {
        self.transcript
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl Drop for MockGreetdServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Nudge accept loop if needed and join cleanly.
        let _ = UnixStream::connect(&self.sock_path);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let _ = fs::remove_file(&self.sock_path);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MockPhase {
    Idle,
    AwaitingInfoAck,
    AwaitingPassword,
    AwaitingOtp,
    Authenticated,
    FailedAwaitingCancel,
}

fn handle_mock_connection(
    stream: &mut UnixStream,
    cfg: &MockGreetdConfig,
    transcript: &Arc<Mutex<MockGreetdTranscript>>,
) {
    let mut phase = MockPhase::Idle;
    let mut active_user = String::new();

    while let Ok(req) = read_wire_message::<_, GreetdRequest>(stream) {
        if let Ok(mut guard) = transcript.lock() {
            guard.requests.push(req.clone());
        }

        let resp = match req {
            GreetdRequest::CreateSession { username } => {
                if phase != MockPhase::Idle {
                    GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "session already in progress".to_string(),
                    }
                } else {
                    active_user = username;
                    if let Some(info) = &cfg.info_banner {
                        phase = MockPhase::AwaitingInfoAck;
                        GreetdResponse::AuthMessage {
                            auth_message_type: AuthMessageType::Info,
                            auth_message: info.clone(),
                        }
                    } else {
                        phase = MockPhase::AwaitingPassword;
                        GreetdResponse::AuthMessage {
                            auth_message_type: AuthMessageType::Secret,
                            auth_message: "Password:".to_string(),
                        }
                    }
                }
            }
            GreetdRequest::PostAuthMessageResponse { mut response } => {
                let res = match phase {
                    MockPhase::AwaitingInfoAck => {
                        phase = MockPhase::AwaitingPassword;
                        GreetdResponse::AuthMessage {
                            auth_message_type: AuthMessageType::Secret,
                            auth_message: "Password:".to_string(),
                        }
                    }
                    MockPhase::AwaitingPassword => {
                        let pw_ok = active_user == cfg.expected_username
                            && response.as_deref() == Some(cfg.expected_password.as_str());
                        if pw_ok {
                            if cfg.expected_otp.is_some() {
                                phase = MockPhase::AwaitingOtp;
                                GreetdResponse::AuthMessage {
                                    auth_message_type: AuthMessageType::Visible,
                                    auth_message: "Verification code:".to_string(),
                                }
                            } else {
                                phase = MockPhase::Authenticated;
                                GreetdResponse::Success
                            }
                        } else {
                            phase = MockPhase::FailedAwaitingCancel;
                            if let Ok(mut guard) = transcript.lock() {
                                guard.auth_errors_returned += 1;
                            }
                            GreetdResponse::Error {
                                error_type: ErrorType::AuthError,
                                description: "Authentication failure".to_string(),
                            }
                        }
                    }
                    MockPhase::AwaitingOtp => {
                        if response.as_deref() == cfg.expected_otp.as_deref() {
                            phase = MockPhase::Authenticated;
                            GreetdResponse::Success
                        } else {
                            phase = MockPhase::FailedAwaitingCancel;
                            if let Ok(mut guard) = transcript.lock() {
                                guard.auth_errors_returned += 1;
                            }
                            GreetdResponse::Error {
                                error_type: ErrorType::AuthError,
                                description: "Invalid verification code".to_string(),
                            }
                        }
                    }
                    _ => GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "unexpected post_auth_message_response".to_string(),
                    },
                };
                if let Some(ref mut s) = response {
                    // SAFETY: Overwriting UTF-8 bytes with 0x00 yields valid NUL UTF-8 bytes.
                    unsafe {
                        volatile_zeroize(s.as_bytes_mut());
                    }
                }
                res
            }
            GreetdRequest::StartSession { cmd, env } => {
                if phase != MockPhase::Authenticated {
                    GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "cannot start session before authentication".to_string(),
                    }
                } else if cmd.is_empty() {
                    GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "empty session command".to_string(),
                    }
                } else {
                    if let Ok(mut guard) = transcript.lock() {
                        guard.started_cmd = Some(cmd);
                        guard.started_env = Some(env);
                    }
                    phase = MockPhase::Idle;
                    GreetdResponse::Success
                }
            }
            GreetdRequest::CancelSession => {
                if let Ok(mut guard) = transcript.lock() {
                    guard.cancelled_count += 1;
                }
                phase = MockPhase::Idle;
                active_user.clear();
                GreetdResponse::Success
            }
        };

        if write_wire_message(stream, &resp).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_sock_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!(
            "selandia-greeter-{tag}-{}-{nanos}.sock",
            std::process::id()
        ))
    }

    #[test]
    fn wire_codec_matches_official_greetd_native_endian_u32_and_json_schema() {
        let mut wire = Vec::new();
        let req = GreetdRequest::CreateSession {
            username: "alice".to_string(),
        };
        write_wire_message(&mut wire, &req).unwrap();

        let len = u32::from_ne_bytes(wire[0..4].try_into().unwrap()) as usize;
        assert_eq!(len, wire.len() - 4);
        let json_str = std::str::from_utf8(&wire[4..]).unwrap();
        assert!(json_str.contains(r#""type":"create_session""#));
        assert!(json_str.contains(r#""username":"alice""#));

        let decoded: GreetdRequest = read_wire_message(&mut &wire[..]).unwrap();
        assert_eq!(decoded, req);

        // Verify all official `greetd` response variants deserialize cleanly.
        for (raw, expected) in [
            (r#"{"type":"success"}"#, GreetdResponse::Success),
            (
                r#"{"type":"error","error_type":"auth_error","description":"bad pass"}"#,
                GreetdResponse::Error {
                    error_type: ErrorType::AuthError,
                    description: "bad pass".to_string(),
                },
            ),
            (
                r#"{"type":"error","error_type":"error","description":"ipc fail"}"#,
                GreetdResponse::Error {
                    error_type: ErrorType::Error,
                    description: "ipc fail".to_string(),
                },
            ),
            (
                r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#,
                GreetdResponse::AuthMessage {
                    auth_message_type: AuthMessageType::Secret,
                    auth_message: "Password:".to_string(),
                },
            ),
            (
                r#"{"type":"auth_message","auth_message_type":"visible","auth_message":"OTP:"}"#,
                GreetdResponse::AuthMessage {
                    auth_message_type: AuthMessageType::Visible,
                    auth_message: "OTP:".to_string(),
                },
            ),
            (
                r#"{"type":"auth_message","auth_message_type":"info","auth_message":"Welcome"}"#,
                GreetdResponse::AuthMessage {
                    auth_message_type: AuthMessageType::Info,
                    auth_message: "Welcome".to_string(),
                },
            ),
            (
                r#"{"type":"auth_message","auth_message_type":"error","auth_message":"Expired"}"#,
                GreetdResponse::AuthMessage {
                    auth_message_type: AuthMessageType::Error,
                    auth_message: "Expired".to_string(),
                },
            ),
        ] {
            let parsed: GreetdResponse = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, expected);
        }

        // Verify PostAuthMessageResponse accepts both omitted and null `response`.
        let omitted: GreetdRequest =
            serde_json::from_str(r#"{"type":"post_auth_message_response"}"#).unwrap();
        let explicit_null: GreetdRequest =
            serde_json::from_str(r#"{"type":"post_auth_message_response","response":null}"#)
                .unwrap();
        assert_eq!(
            omitted,
            GreetdRequest::PostAuthMessageResponse { response: None }
        );
        assert_eq!(omitted, explicit_null);
    }

    #[test]
    fn mock_greetd_server_full_login_and_wrong_password_cancel_retry_flow() {
        let sock = unique_sock_path("login-retry");
        let server = MockGreetdServer::spawn(
            sock.clone(),
            MockGreetdConfig {
                expected_username: "alice".to_string(),
                expected_password: "correct-horse-battery".to_string(),
                info_banner: None,
                expected_otp: None,
            },
        )
        .expect("spawn mock greetd");

        // 1. Wrong password -> auth_error -> automatic cancel_session -> secret zeroized!
        let mut wrong_pw = b"wrong-secret".to_vec();
        let outcome = drive_initial_login(
            server.socket_path(),
            "alice",
            &mut wrong_pw,
            vec!["niri-session".to_string()],
            vec!["XDG_SESSION_TYPE=wayland".to_string()],
        )
        .expect("IPC roundtrip must succeed");
        assert!(
            wrong_pw.iter().all(|&b| b == 0),
            "wrong password bytes must be volatile-zeroized"
        );
        match outcome {
            AuthFlowOutcome::Failed {
                error_type,
                description,
            } => {
                assert_eq!(error_type, ErrorType::AuthError);
                assert!(description.contains("Authentication failure"));
            }
            _ => panic!("expected AuthError failure on wrong password"),
        }

        let mid_transcript = server.transcript();
        assert_eq!(mid_transcript.auth_errors_returned, 1);
        assert_eq!(mid_transcript.cancelled_count, 1);
        assert!(mid_transcript.started_cmd.is_none());

        // 2. Retry with correct password -> create_session -> secret -> start_session -> Success!
        let mut right_pw = b"correct-horse-battery".to_vec();
        let ok_outcome = drive_initial_login(
            server.socket_path(),
            "alice",
            &mut right_pw,
            vec!["niri-session".to_string()],
            vec![
                "XDG_SESSION_TYPE=wayland".to_string(),
                "XDG_CURRENT_DESKTOP=niri".to_string(),
            ],
        )
        .expect("retry IPC roundtrip must succeed");
        assert!(
            right_pw.iter().all(|&b| b == 0),
            "correct password bytes must be volatile-zeroized"
        );
        assert!(matches!(ok_outcome, AuthFlowOutcome::SessionStarted));

        let final_transcript = server.transcript();
        assert_eq!(
            final_transcript.started_cmd,
            Some(vec!["niri-session".to_string()])
        );
        assert_eq!(
            final_transcript.started_env,
            Some(vec![
                "XDG_SESSION_TYPE=wayland".to_string(),
                "XDG_CURRENT_DESKTOP=niri".to_string(),
            ])
        );
    }

    #[test]
    fn mock_greetd_server_handles_info_banner_and_visible_otp_challenge_flow() {
        let sock = unique_sock_path("otp-flow");
        let server = MockGreetdServer::spawn(
            sock.clone(),
            MockGreetdConfig {
                expected_username: "alice".to_string(),
                expected_password: "nyx-pass".to_string(),
                info_banner: Some("Welcome to Selandia Nyx".to_string()),
                expected_otp: Some("424242".to_string()),
            },
        )
        .expect("spawn mock greetd");

        let mut pw = b"nyx-pass".to_vec();
        let step1 = drive_initial_login(
            server.socket_path(),
            "alice",
            &mut pw,
            vec!["niri-session".to_string()],
            vec!["XDG_SESSION_TYPE=wayland".to_string()],
        )
        .unwrap();
        assert!(pw.iter().all(|&b| b == 0));

        let (client, prompt_type, prompt, banner) = match step1 {
            AuthFlowOutcome::NeedsPrompt {
                client,
                prompt_type,
                prompt,
                banner,
            } => (client, prompt_type, prompt, banner),
            _ => panic!("expected visible OTP challenge"),
        };
        assert_eq!(prompt_type, AuthMessageType::Visible);
        assert_eq!(prompt, "Verification code:");
        assert_eq!(banner.as_deref(), Some("Welcome to Selandia Nyx"));

        let mut otp = b"424242".to_vec();
        let step2 = drive_challenge_response(
            client,
            &mut otp,
            vec!["niri-session".to_string()],
            vec!["XDG_SESSION_TYPE=wayland".to_string()],
        )
        .unwrap();
        assert!(otp.iter().all(|&b| b == 0));
        assert!(matches!(step2, AuthFlowOutcome::SessionStarted));
    }
}
