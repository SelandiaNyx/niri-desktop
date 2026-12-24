//! Synchronous `greetd` Unix socket client and interactive PAM conversation loop.
//!
//! Wraps caller secret slices in [`ZeroizeSliceGuard`] so passwords are volatile-zeroized on
//! every return path (`Ok`, `Err`, `?`, `TooManyPamRounds`, or panic unwind).

use std::env;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_lock::security::volatile_zeroize;

use super::wire::{
    AuthMessageType, ErrorType, GREETD_SOCK_ENV, GreetdIpcError, GreetdRequest, GreetdResponse,
    MAX_PAM_ROUNDS, ZeroizeGreetdRequest, read_wire_message, write_wire_message,
};

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// RAII guard that unconditionally volatile-zeroizes a borrowed secret slice on drop.
struct ZeroizeSliceGuard<'a>(&'a mut [u8]);

impl ZeroizeSliceGuard<'_> {
    fn as_mut_slice(&mut self) -> &mut [u8] {
        self.0
    }
}

impl Drop for ZeroizeSliceGuard<'_> {
    fn drop(&mut self) {
        volatile_zeroize(self.0);
    }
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
    let secret_guard = ZeroizeSliceGuard(initial_password);
    let mut client = GreetdClient::connect(sock_path)?;
    let first_resp = client.create_session(username)?;
    drive_pam_loop(client, first_resp, Some(secret_guard), cmd, env)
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
    mut pending_initial_secret: Option<ZeroizeSliceGuard<'_>>,
    cmd: Vec<String>,
    env: Vec<String>,
) -> Result<AuthFlowOutcome, GreetdIpcError> {
    let mut latest_banner: Option<String> = None;

    for _ in 0..MAX_PAM_ROUNDS {
        match current {
            GreetdResponse::Success => {
                drop(pending_initial_secret.take());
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
                drop(pending_initial_secret.take());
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
                    current = client.post_auth_message_response(None)?;
                }
                AuthMessageType::Secret => {
                    if let Some(mut secret) = pending_initial_secret.take() {
                        current = client.post_secret_response(secret.as_mut_slice())?;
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
                    drop(pending_initial_secret.take());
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

    drop(pending_initial_secret.take());
    let _ = client.cancel_session();
    Err(GreetdIpcError::TooManyPamRounds)
}
